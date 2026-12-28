//! Browservice-style live modern web rendering engine for RetroWeb (`:88` virtual port).
//!
//! Architecture modeled on real `ttalvitie/browservice` (`retrojsvice`):
//! - **Zero inner topbar**: 100% full-bleed viewport (`<img>` double-buffered stage); the guest
//!   browser's own native Back/Forward/Reload/Address bar is used directly, and keyboard + mouse
//!   + wheel events are forwarded directly from the viewport.
//! - **True Multi-Window & Client-Side Popups (`wid`)**:
//!   - Every client browser window/tab gets its own persistent `wid` (stored in `window.name`
//!     so same-window navigations/redirects reuse the exact same backend tab while separate
//!     browser windows get completely independent tabs & viewport resolutions).
//!   - On Windows Edge WebView2 (`WV2_HOST_CS` v7), **100% of tabs AND `NewWindowRequested`
//!     popups** are hosted on off-screen `HiddenHostForm` surfaces (`-5000, -5000, 2560x1600`),
//!     so **zero visible popup windows ever appear on the host desktop** — neither for normal
//!     pages nor for `window.open` / `target="_blank"`.
//!   - When a page opens a popup (`window.open` or `<a target="_blank">`), CDP `Target.targetCreated`
//!     (`openerId`) attaches a dedicated `TabWorker` under `pop_<n>` and notifies the parent
//!     client window, which calls client-side `window.open(...)` so an **actual popup window**
//!     opens on the retro client OS with its own separate live render!
//! - **Locked 1:1 Desktop Resolution**: Each window's persistent CDP `TabWorker` keeps
//!   `Emulation.setDeviceMetricsOverride` (`deviceScaleFactor: 1.0, mobile: false`) active across
//!   all scroll/click/key events, with Win32 `SetProcessDPIAware()` + `--force-device-scale-factor=1`.
//! - **High-FPS Streaming & Strict FIFO Input**: `Page.startScreencast` + `65ms` viewport
//!   `Page.captureScreenshot` safety net + `1400ms` HTTP `keep-alive` long-polling (`204` on idle),
//!   paired with a single-in-flight client FIFO XHR queue and IE5-IE8 vs W3C mouse-button bitmask
//!   normalization so `<button>` clicks never reorder or misfire as middle-clicks.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use anyhow::{anyhow, Context, Result};
use base64::Engine;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot, watch, Mutex, Notify};
use tracing::{debug, info, warn};

use crate::ape_net::{is_windows_host, normalize_host_path, to_native_os_path};
use crate::html_retro::LinkMode;
use crate::http_wire::{
    HttpResponse, ParsedRequest, StreamDlProgress, StreamDlState, StreamingDownload,
};

/// Check whether a vintage guest browser's `User-Agent` is capable of driving Browservice
/// (JavaScript `Image` + `XMLHttpRequest`/ActiveX or HTML `ISMAP` image maps: IE 4+, Netscape 4+,
/// Mozilla/Firefox/RetroZilla, Opera 5+, Safari, Chrome, etc., while excluding CLI fetchers
/// like `curl`, `Wget`, `Lynx`, or `Mosaic/1`–`2` text/early clients).
pub fn is_guest_browser_capable(user_agent: Option<&str>) -> bool {
    let Some(ua) = user_agent.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let low = ua.to_ascii_lowercase();
    for text_only in [
        "lynx",
        "w3m",
        "links/",
        "elinks",
        "curl/",
        "wget/",
        "ncsa_mosaic/",
        "mosaic/1",
        "mosaic/2",
        "arachne",
        "dillo",
        "webtv/1",
    ] {
        if low.contains(text_only) {
            return false;
        }
    }
    if let Some(idx) = low.find("msie ") {
        let rest = &low[idx + 5..];
        let major: u32 = rest
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect::<String>()
            .parse()
            .unwrap_or(0);
        return major >= 4;
    }
    if low.starts_with("mozilla/") {
        let ver_str: String = low["mozilla/".len()..]
            .chars()
            .take_while(|c| c.is_ascii_digit() || *c == '.')
            .collect();
        let major: f32 = ver_str.parse().unwrap_or(0.0);
        return major >= 4.0;
    }
    low.contains("opera")
        || low.contains("gecko")
        || low.contains("khtml")
        || low.contains("webkit")
        || low.contains("chrome")
        || low.contains("safari")
        || low.contains("icab")
}

/// Known browser engines that Browservice can drive locally.
#[derive(Debug, Clone, Serialize)]
pub struct BrowserBackendInfo {
    pub kind: BrowserBackendKind,
    pub executable: PathBuf,
    pub display_name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum BrowserBackendKind {
    /// Native Windows Edge WebView2 (`EmbeddedBrowserWebView.dll` + auto-compiled C# COM host)
    EdgeWebView2Com,
    /// Standard Chromium / Chrome / Edge / Brave CLI (`--headless=new --remote-debugging-port=...`)
    ChromiumCli,
}

pub fn discover_browser_candidates(configured_path: Option<&str>) -> Vec<BrowserBackendInfo> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();

    let mut push_unique = |info: BrowserBackendInfo| {
        let key = format!("{:?}:{}", info.kind, info.executable.to_string_lossy());
        if seen.insert(key) {
            out.push(info);
        }
    };

    if let Some(raw) = configured_path.map(str::trim).filter(|s| !s.is_empty()) {
        let p = PathBuf::from(normalize_host_path(raw));
        if p.exists() {
            let lower = p.to_string_lossy().to_ascii_lowercase();
            let kind = if is_windows_host() && lower.contains("webview2") {
                BrowserBackendKind::EdgeWebView2Com
            } else {
                BrowserBackendKind::ChromiumCli
            };
            push_unique(BrowserBackendInfo {
                kind,
                display_name: format!("Configured Browser ({})", p.display()),
                executable: p,
            });
        }
    }

    if let Ok(env_bin) = std::env::var("RETROWEB_BROWSER_BIN") {
        let p = PathBuf::from(normalize_host_path(env_bin.trim()));
        if p.exists() {
            let lower = p.to_string_lossy().to_ascii_lowercase();
            let kind = if is_windows_host() && lower.contains("webview2") {
                BrowserBackendKind::EdgeWebView2Com
            } else {
                BrowserBackendKind::ChromiumCli
            };
            push_unique(BrowserBackendInfo {
                kind,
                display_name: format!("Env Browser ({})", p.display()),
                executable: p,
            });
        }
    }

    if is_windows_host() {
        for base in [
            "/c/Program Files (x86)/Microsoft/EdgeWebView/Application",
            "/c/Program Files/Microsoft/EdgeWebView/Application",
            "C:\\Program Files (x86)\\Microsoft\\EdgeWebView\\Application",
            "C:\\Program Files\\Microsoft\\EdgeWebView\\Application",
        ] {
            let base_path = PathBuf::from(normalize_host_path(base));
            if let Ok(entries) = std::fs::read_dir(&base_path) {
                let mut versions: Vec<PathBuf> = entries
                    .flatten()
                    .map(|e| e.path())
                    .filter(|p| p.join("msedgewebview2.exe").exists())
                    .collect();
                versions.sort();
                versions.reverse();
                for ver_dir in versions {
                    if find_ebwebview_dll(&ver_dir).is_some() && find_dotnet_csc().is_some() {
                        push_unique(BrowserBackendInfo {
                            kind: BrowserBackendKind::EdgeWebView2Com,
                            executable: ver_dir.join("msedgewebview2.exe"),
                            display_name: "Microsoft Edge WebView2 Runtime".to_string(),
                        });
                    }
                }
            }
        }

        let win_cli_candidates: &[(&str, &str)] = &[
            (
                "/c/Program Files (x86)/Microsoft/Edge/Application/msedge.exe",
                "Microsoft Edge",
            ),
            (
                "/c/Program Files/Microsoft/Edge/Application/msedge.exe",
                "Microsoft Edge",
            ),
            (
                "C:\\Program Files (x86)\\Microsoft\\Edge\\Application\\msedge.exe",
                "Microsoft Edge",
            ),
            (
                "C:\\Program Files\\Microsoft\\Edge\\Application\\msedge.exe",
                "Microsoft Edge",
            ),
            (
                "/c/Program Files/Google/Chrome/Application/chrome.exe",
                "Google Chrome",
            ),
            (
                "/c/Program Files (x86)/Google/Chrome/Application/chrome.exe",
                "Google Chrome",
            ),
            (
                "C:\\Program Files\\Google\\Chrome\\Application\\chrome.exe",
                "Google Chrome",
            ),
            (
                "C:\\Program Files (x86)\\Google\\Chrome\\Application\\chrome.exe",
                "Google Chrome",
            ),
            (
                "/c/Program Files/BraveSoftware/Brave-Browser/Application/brave.exe",
                "Brave Browser",
            ),
            (
                "C:\\Program Files\\BraveSoftware\\Brave-Browser\\Application\\brave.exe",
                "Brave Browser",
            ),
        ];
        for (cand, label) in win_cli_candidates {
            let p = PathBuf::from(normalize_host_path(cand));
            if p.exists() {
                push_unique(BrowserBackendInfo {
                    kind: BrowserBackendKind::ChromiumCli,
                    display_name: (*label).to_string(),
                    executable: p,
                });
            }
        }
    }

    let unix_candidates: &[(&str, &str)] = &[
        ("/usr/bin/chromium", "System Chromium"),
        ("/usr/bin/chromium-browser", "System Chromium"),
        ("/snap/bin/chromium", "Snap Chromium"),
        ("/usr/bin/google-chrome", "Google Chrome"),
        ("/usr/bin/google-chrome-stable", "Google Chrome"),
        ("/usr/bin/microsoft-edge", "Microsoft Edge (Linux)"),
        ("/usr/bin/microsoft-edge-stable", "Microsoft Edge (Linux)"),
        ("/usr/bin/brave-browser", "Brave Browser"),
        (
            "/Applications/Microsoft Edge.app/Contents/MacOS/Microsoft Edge",
            "Microsoft Edge (macOS)",
        ),
        (
            "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            "Google Chrome (macOS)",
        ),
        (
            "/Applications/Chromium.app/Contents/MacOS/Chromium",
            "Chromium (macOS)",
        ),
    ];
    for (cand, label) in unix_candidates {
        let p = PathBuf::from(cand);
        if p.exists() {
            push_unique(BrowserBackendInfo {
                kind: BrowserBackendKind::ChromiumCli,
                display_name: (*label).to_string(),
                executable: p,
            });
        }
    }

    if let Ok(path_var) = std::env::var("PATH") {
        let sep = if is_windows_host() && path_var.contains(';') {
            ';'
        } else {
            ':'
        };
        for dir in path_var.split(sep) {
            for bin in [
                "chromium",
                "chromium-browser",
                "google-chrome",
                "microsoft-edge",
                "msedge.exe",
                "chrome.exe",
            ] {
                let cand = PathBuf::from(normalize_host_path(&format!(
                    "{}/{}",
                    dir.trim_end_matches(['/', '\\']),
                    bin
                )));
                if cand.exists() {
                    push_unique(BrowserBackendInfo {
                        kind: BrowserBackendKind::ChromiumCli,
                        display_name: format!("PATH Browser ({bin})"),
                        executable: cand,
                    });
                }
            }
        }
    }

    out
}

fn find_ebwebview_dll(ver_dir: &Path) -> Option<(PathBuf, &'static str)> {
    for (arch, flag) in [("x64", "x64"), ("x86", "x86"), ("arm64", "arm64")] {
        let dll = ver_dir
            .join("EBWebView")
            .join(arch)
            .join("EmbeddedBrowserWebView.dll");
        if dll.exists() {
            return Some((dll, flag));
        }
    }
    None
}

fn find_dotnet_csc() -> Option<PathBuf> {
    for cand in [
        "/c/Windows/Microsoft.NET/Framework64/v4.0.30319/csc.exe",
        "/c/Windows/Microsoft.NET/Framework/v4.0.30319/csc.exe",
        "C:\\Windows\\Microsoft.NET\\Framework64\\v4.0.30319\\csc.exe",
        "C:\\Windows\\Microsoft.NET\\Framework\\v4.0.30319\\csc.exe",
    ] {
        let p = PathBuf::from(normalize_host_path(cand));
        if p.exists() {
            return Some(p);
        }
    }
    None
}

const WV2_HOST_VERSION: &str = "v9";

/// Self-contained C# 5 Win32 WebView2 COM host (`retroweb-wv2-host-v7-{arch}.exe`):
/// - Calls Win32 `SetProcessDPIAware()` + `--force-device-scale-factor=1 --high-dpi-support=1`
///   `--disable-popup-blocking` so Windows display scaling never shrinks viewports into mobile width.
/// - Hosts EVERY tab AND EVERY `NewWindowRequested` popup (`window.open` / `target="_blank"`)
///   on its own off-screen `HiddenHostForm` at `(-5000, -5000, 2560, 1600)` (`WS_EX_TOOLWINDOW |
///   WS_EX_NOACTIVATE`), so **zero visible windows ever appear on the Windows host desktop**!
/// - Subscribes to `ICoreWebView2_4.add_DownloadStarting` (`args.put_Handled(1)`) so Edge's
///   built-in download UI bubble is suppressed while CDP `Browser.setDownloadBehavior` streams
///   the file directly through RetroWeb's proxy to the client browser.
/// - Exposes a local loopback control socket (`127.0.0.1:<ctrlPort>`) accepting `"NEW\t<url>\n"`
///   so RetroWeb creates new multi-window tabs via `_env.CreateCoreWebView2Controller` instead of
///   unparented `PUT /json/new`.
const WV2_HOST_CS: &str = r#"
using System;
using System.Collections.Generic;
using System.Drawing;
using System.IO;
using System.Net;
using System.Net.Sockets;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using System.Windows.Forms;

[StructLayout(LayoutKind.Sequential)]
public struct tagRECT {
    public int left;
    public int top;
    public int right;
    public int bottom;
}

// Separate COM IUnknown interfaces (Options6 does not inherit Options).
[ComImport, Guid("2FDE08A8-1E9A-4766-8C05-95A9CEB9D1C5"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface ICoreWebView2EnvironmentOptions {
    [PreserveSig] int get_AdditionalBrowserArguments(out IntPtr value);
    [PreserveSig] int put_AdditionalBrowserArguments([MarshalAs(UnmanagedType.LPWStr)] string value);
    [PreserveSig] int get_Language(out IntPtr value);
    [PreserveSig] int put_Language([MarshalAs(UnmanagedType.LPWStr)] string value);
    [PreserveSig] int get_TargetCompatibleBrowserVersion(out IntPtr value);
    [PreserveSig] int put_TargetCompatibleBrowserVersion([MarshalAs(UnmanagedType.LPWStr)] string value);
    [PreserveSig] int get_AllowSingleSignOnUsingOSPrimaryAccount(out int value);
    [PreserveSig] int put_AllowSingleSignOnUsingOSPrimaryAccount(int value);
}

[ComImport, Guid("57D29CC3-C84F-42A0-B0E2-EFFBD5E179DE"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface ICoreWebView2EnvironmentOptions6 {
    [PreserveSig] int get_AreBrowserExtensionsEnabled(out int value);
    [PreserveSig] int put_AreBrowserExtensionsEnabled(int value);
}

[ComVisible(true), ClassInterface(ClassInterfaceType.None)]
public class AdblockEnvironmentOptions : ICoreWebView2EnvironmentOptions, ICoreWebView2EnvironmentOptions6 {
    string arguments, language;
    // The WebView2 SDK that introduced Profile7 targets this browser version.
    string targetVersion = "120.0.2210.55";
    int sso, extensions = 1;
    static IntPtr CopyString(string value) {
        return value == null ? IntPtr.Zero : Marshal.StringToCoTaskMemUni(value);
    }
    public int get_AdditionalBrowserArguments(out IntPtr value) { value = CopyString(arguments); return 0; }
    public int put_AdditionalBrowserArguments(string value) { arguments = value; return 0; }
    public int get_Language(out IntPtr value) { value = CopyString(language); return 0; }
    public int put_Language(string value) { language = value; return 0; }
    public int get_TargetCompatibleBrowserVersion(out IntPtr value) { value = CopyString(targetVersion); return 0; }
    public int put_TargetCompatibleBrowserVersion(string value) { targetVersion = value; return 0; }
    public int get_AllowSingleSignOnUsingOSPrimaryAccount(out int value) { value = sso; return 0; }
    public int put_AllowSingleSignOnUsingOSPrimaryAccount(int value) { sso = value; return 0; }
    public int get_AreBrowserExtensionsEnabled(out int value) { value = extensions; return 0; }
    public int put_AreBrowserExtensionsEnabled(int value) { extensions = value; return 0; }
}

[ComImport, Guid("DF1AAB27-82B9-4AB6-AAE8-017A49398C14"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface ICoreWebView2ProfileAddBrowserExtensionCompletedHandler {
    [PreserveSig] int Invoke(int errorCode, IntPtr extension);
}

[ComVisible(true), ClassInterface(ClassInterfaceType.None)]
public class AdblockInstallHandler : ICoreWebView2ProfileAddBrowserExtensionCompletedHandler {
    readonly ManualResetEvent ready;
    public AdblockInstallHandler(ManualResetEvent ready) { this.ready = ready; }
    public int Invoke(int errorCode, IntPtr extension) {
        if (errorCode < 0 || extension == IntPtr.Zero) {
            Program.AdblockFailure("AddBrowserExtension failed: 0x" + errorCode.ToString("X8"));
            return 0;
        }
        try {
            Program.AdblockInstalled = true;
            File.WriteAllText(Program.AdblockReadyFile, "ready");
            Program.LogMsg("Browservice adblock extension installed");
            ready.Set();
        } catch (Exception ex) { Program.AdblockFailure(ex.Message); }
        return 0;
    }
}

[ComImport, Guid("4E8A3389-C9D8-4BD2-B6B5-124FEE6CC14D"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface ICoreWebView2CreateCoreWebView2EnvironmentCompletedHandler {
    [PreserveSig]
    int Invoke(int errorCode, [MarshalAs(UnmanagedType.Interface)] ICoreWebView2Environment createdEnvironment);
}

[ComImport, Guid("6C4819F3-C9B7-4260-8127-C9F5BDE7F68C"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface ICoreWebView2CreateCoreWebView2ControllerCompletedHandler {
    [PreserveSig]
    int Invoke(int errorCode, [MarshalAs(UnmanagedType.Interface)] ICoreWebView2Controller createdController);
}

[ComImport, Guid("B96D755E-0319-4E92-A296-23436F46A1FC"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface ICoreWebView2Environment {
    [PreserveSig]
    int CreateCoreWebView2Controller(
        IntPtr parentWindow,
        [MarshalAs(UnmanagedType.Interface)] ICoreWebView2CreateCoreWebView2ControllerCompletedHandler handler);
    [PreserveSig] int CreateWebResourceResponse(IntPtr content, int statusCode, [MarshalAs(UnmanagedType.LPWStr)] string reasonPhrase, [MarshalAs(UnmanagedType.LPWStr)] string headers, out IntPtr response);
    [PreserveSig] int get_BrowserVersionString(out IntPtr versionInfo);
    [PreserveSig] int add_NewBrowserVersionAvailable(IntPtr eventHandler, out long token);
    [PreserveSig] int remove_NewBrowserVersionAvailable(long token);
}

[ComImport, Guid("4D00C0D1-9434-4EB6-8078-8697A560334F"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface ICoreWebView2Controller {
    [PreserveSig] int get_IsVisible(out int isVisible);
    [PreserveSig] int put_IsVisible(int isVisible);
    [PreserveSig] int get_Bounds(out tagRECT bounds);
    [PreserveSig] int put_Bounds(tagRECT bounds);
    [PreserveSig] int get_ZoomFactor(out double zoomFactor);
    [PreserveSig] int put_ZoomFactor(double zoomFactor);
    [PreserveSig] int add_ZoomFactorChanged(IntPtr eventHandler, out long token);
    [PreserveSig] int remove_ZoomFactorChanged(long token);
    [PreserveSig] int SetBoundsAndZoomFactor(tagRECT bounds, double zoomFactor);
    [PreserveSig] int MoveFocus(int reason);
    [PreserveSig] int add_MoveFocusRequested(IntPtr eventHandler, out long token);
    [PreserveSig] int remove_MoveFocusRequested(long token);
    [PreserveSig] int add_GotFocus(IntPtr eventHandler, out long token);
    [PreserveSig] int remove_GotFocus(long token);
    [PreserveSig] int add_LostFocus(IntPtr eventHandler, out long token);
    [PreserveSig] int remove_LostFocus(long token);
    [PreserveSig] int add_AcceleratorKeyPressed(IntPtr eventHandler, out long token);
    [PreserveSig] int remove_AcceleratorKeyPressed(long token);
    [PreserveSig] int get_ParentWindow(out IntPtr parentWindow);
    [PreserveSig] int put_ParentWindow(IntPtr parentWindow);
    [PreserveSig] int NotifyParentWindowPositionChanged();
    [PreserveSig] int Close();
    [PreserveSig] int get_CoreWebView2([MarshalAs(UnmanagedType.Interface)] out ICoreWebView2 coreWebView2);
}

[ComImport, Guid("C10E7F7B-B585-46F0-A623-8BEFBF3E4EE0"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface ICoreWebView2Deferral {
    [PreserveSig] int Complete();
}

[ComImport, Guid("5EAF559F-B46E-4397-8860-E422F287FF1E"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface ICoreWebView2WindowFeatures {
    [PreserveSig] int get_HasPosition(out int value);
    [PreserveSig] int get_HasSize(out int value);
    [PreserveSig] int get_Left(out uint value);
    [PreserveSig] int get_Top(out uint value);
    [PreserveSig] int get_Height(out uint value);
    [PreserveSig] int get_Width(out uint value);
    [PreserveSig] int get_ShouldDisplayMenuBar(out int value);
    [PreserveSig] int get_ShouldDisplayStatus(out int value);
    [PreserveSig] int get_ShouldDisplayToolbar(out int value);
    [PreserveSig] int get_ShouldDisplayScrollBars(out int value);
}

[ComImport, Guid("34ACB11C-FC37-4418-9132-F9C21D1EAFB9"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface ICoreWebView2NewWindowRequestedEventArgs {
    [PreserveSig] int get_Uri(out IntPtr uri);
    [PreserveSig] int put_NewWindow([MarshalAs(UnmanagedType.Interface)] ICoreWebView2 newWindow);
    [PreserveSig] int get_NewWindow([MarshalAs(UnmanagedType.Interface)] out ICoreWebView2 newWindow);
    [PreserveSig] int put_Handled(int handled);
    [PreserveSig] int get_Handled(out int handled);
    [PreserveSig] int get_IsUserInitiated(out int isUserInitiated);
    [PreserveSig] int GetDeferral([MarshalAs(UnmanagedType.Interface)] out ICoreWebView2Deferral deferral);
    [PreserveSig] int get_WindowFeatures([MarshalAs(UnmanagedType.Interface)] out ICoreWebView2WindowFeatures value);
}

[ComImport, Guid("D4C185FE-C81C-4989-97AF-2D3FA7AB5651"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface ICoreWebView2NewWindowRequestedEventHandler {
    [PreserveSig]
    int Invoke(
        [MarshalAs(UnmanagedType.Interface)] ICoreWebView2 sender,
        [MarshalAs(UnmanagedType.Interface)] ICoreWebView2NewWindowRequestedEventArgs args);
}

[ComImport, Guid("5C4889F0-5EF6-4C5A-952C-D8F1B92D0574"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface ICoreWebView2CallDevToolsProtocolMethodCompletedHandler {
    [PreserveSig] int Invoke(int errorCode, [MarshalAs(UnmanagedType.LPWStr)] string result);
}

[ComImport, Guid("5C19E9E0-092F-486B-AFFA-CA8231913039"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface ICoreWebView2WindowCloseRequestedEventHandler {
    [PreserveSig] int Invoke([MarshalAs(UnmanagedType.Interface)] ICoreWebView2 sender, IntPtr args);
}

[ComImport, Guid("E99BBE21-43E9-4544-A732-282764EAFA60"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface ICoreWebView2DownloadStartingEventArgs {
    [PreserveSig] int get_DownloadOperation(out IntPtr downloadOperation);
    [PreserveSig] int get_Cancel(out int cancel);
    [PreserveSig] int put_Cancel(int cancel);
    [PreserveSig] int get_ResultFilePath(out IntPtr resultFilePath);
    [PreserveSig] int put_ResultFilePath([MarshalAs(UnmanagedType.LPWStr)] string resultFilePath);
    [PreserveSig] int get_Handled(out int handled);
    [PreserveSig] int put_Handled(int handled);
    [PreserveSig] int GetDeferral([MarshalAs(UnmanagedType.Interface)] out ICoreWebView2Deferral deferral);
}

[ComImport, Guid("EFEDC989-C396-41CA-83F7-07F845A55724"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface ICoreWebView2DownloadStartingEventHandler {
    [PreserveSig]
    int Invoke(
        [MarshalAs(UnmanagedType.Interface)] ICoreWebView2 sender,
        [MarshalAs(UnmanagedType.Interface)] ICoreWebView2DownloadStartingEventArgs args);
}

[ComImport, Guid("E562E4F0-D7FA-43AC-8D71-C05150499F00"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface ICoreWebView2Settings {
    [PreserveSig] int get_IsScriptEnabled(out int value);
    [PreserveSig] int put_IsScriptEnabled(int value);
    [PreserveSig] int get_IsWebMessageEnabled(out int value);
    [PreserveSig] int put_IsWebMessageEnabled(int value);
    [PreserveSig] int get_AreDefaultScriptDialogsEnabled(out int value);
    [PreserveSig] int put_AreDefaultScriptDialogsEnabled(int value);
    [PreserveSig] int get_IsStatusBarEnabled(out int value);
    [PreserveSig] int put_IsStatusBarEnabled(int value);
    [PreserveSig] int get_AreDevToolsEnabled(out int value);
    [PreserveSig] int put_AreDevToolsEnabled(int value);
    [PreserveSig] int get_AreDefaultContextMenusEnabled(out int value);
    [PreserveSig] int put_AreDefaultContextMenusEnabled(int value);
}

[ComImport, Guid("76ECEACB-0462-4D94-AC83-423A6793775E"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface ICoreWebView2 {
    [PreserveSig] int get_Settings([MarshalAs(UnmanagedType.Interface)] out ICoreWebView2Settings settings);
    [PreserveSig] int get_Source(out IntPtr uri);
    [PreserveSig] int Navigate([MarshalAs(UnmanagedType.LPWStr)] string uri);
    [PreserveSig] int NavigateToString([MarshalAs(UnmanagedType.LPWStr)] string htmlContent);
    [PreserveSig] int add_NavigationStarting(IntPtr eventHandler, out long token);
    [PreserveSig] int remove_NavigationStarting(long token);
    [PreserveSig] int add_ContentLoading(IntPtr eventHandler, out long token);
    [PreserveSig] int remove_ContentLoading(long token);
    [PreserveSig] int add_SourceChanged(IntPtr eventHandler, out long token);
    [PreserveSig] int remove_SourceChanged(long token);
    [PreserveSig] int add_HistoryChanged(IntPtr eventHandler, out long token);
    [PreserveSig] int remove_HistoryChanged(long token);
    [PreserveSig] int add_NavigationCompleted(IntPtr eventHandler, out long token);
    [PreserveSig] int remove_NavigationCompleted(long token);
    [PreserveSig] int add_FrameNavigationStarting(IntPtr eventHandler, out long token);
    [PreserveSig] int remove_FrameNavigationStarting(long token);
    [PreserveSig] int add_FrameNavigationCompleted(IntPtr eventHandler, out long token);
    [PreserveSig] int remove_FrameNavigationCompleted(long token);
    [PreserveSig] int add_ScriptDialogOpening(IntPtr eventHandler, out long token);
    [PreserveSig] int remove_ScriptDialogOpening(long token);
    [PreserveSig] int add_PermissionRequested(IntPtr eventHandler, out long token);
    [PreserveSig] int remove_PermissionRequested(long token);
    [PreserveSig] int add_ProcessFailed(IntPtr eventHandler, out long token);
    [PreserveSig] int remove_ProcessFailed(long token);
    [PreserveSig] int AddScriptToExecuteOnDocumentCreated([MarshalAs(UnmanagedType.LPWStr)] string javaScript, IntPtr handler);
    [PreserveSig] int RemoveScriptToExecuteOnDocumentCreated([MarshalAs(UnmanagedType.LPWStr)] string id);
    [PreserveSig] int ExecuteScript([MarshalAs(UnmanagedType.LPWStr)] string javaScript, IntPtr handler);
    [PreserveSig] int CapturePreview(int imageFormat, IntPtr imageStream, IntPtr handler);
    [PreserveSig] int Reload();
    [PreserveSig] int PostWebMessageAsJson([MarshalAs(UnmanagedType.LPWStr)] string webMessageAsJson);
    [PreserveSig] int PostWebMessageAsString([MarshalAs(UnmanagedType.LPWStr)] string webMessageAsString);
    [PreserveSig] int add_WebMessageReceived(IntPtr handler, out long token);
    [PreserveSig] int remove_WebMessageReceived(long token);
    [PreserveSig] int CallDevToolsProtocolMethod([MarshalAs(UnmanagedType.LPWStr)] string methodName, [MarshalAs(UnmanagedType.LPWStr)] string parametersAsJson, [MarshalAs(UnmanagedType.Interface)] ICoreWebView2CallDevToolsProtocolMethodCompletedHandler handler);
    [PreserveSig] int get_BrowserProcessId(out uint value);
    [PreserveSig] int get_CanGoBack(out int canGoBack);
    [PreserveSig] int get_CanGoForward(out int canGoForward);
    [PreserveSig] int GoBack();
    [PreserveSig] int GoForward();
    [PreserveSig] int GetDevToolsProtocolEventReceiver([MarshalAs(UnmanagedType.LPWStr)] string eventName, out IntPtr receiver);
    [PreserveSig] int Stop();
    [PreserveSig] int add_NewWindowRequested([MarshalAs(UnmanagedType.Interface)] ICoreWebView2NewWindowRequestedEventHandler eventHandler, out long token);
    [PreserveSig] int remove_NewWindowRequested(long token);
    [PreserveSig] int add_DocumentTitleChanged(IntPtr eventHandler, out long token);
    [PreserveSig] int remove_DocumentTitleChanged(long token);
    [PreserveSig] int get_DocumentTitle(out IntPtr title);
    [PreserveSig] int AddHostObjectToScript([MarshalAs(UnmanagedType.LPWStr)] string name, [In] ref object rawObject);
    [PreserveSig] int RemoveHostObjectFromScript([MarshalAs(UnmanagedType.LPWStr)] string name);
    [PreserveSig] int OpenDevToolsWindow();
    [PreserveSig] int add_ContainsFullScreenElementChanged(IntPtr eventHandler, out long token);
    [PreserveSig] int remove_ContainsFullScreenElementChanged(long token);
    [PreserveSig] int get_ContainsFullScreenElement(out int containsFullScreenElement);
    [PreserveSig] int add_WebResourceRequested(IntPtr eventHandler, out long token);
    [PreserveSig] int remove_WebResourceRequested(long token);
    [PreserveSig] int AddWebResourceRequestedFilter([MarshalAs(UnmanagedType.LPWStr)] string uri, int resourceContext);
    [PreserveSig] int RemoveWebResourceRequestedFilter([MarshalAs(UnmanagedType.LPWStr)] string uri, int resourceContext);
    [PreserveSig] int add_WindowCloseRequested([MarshalAs(UnmanagedType.Interface)] ICoreWebView2WindowCloseRequestedEventHandler eventHandler, out long token);
    [PreserveSig] int remove_WindowCloseRequested(long token);
}

[ComImport, Guid("20D02D59-6DF2-42DC-BD06-F98A694B1302"), InterfaceType(ComInterfaceType.InterfaceIsIUnknown)]
public interface ICoreWebView2_4 {
    // ICoreWebView2 (58 methods)
    [PreserveSig] int get_Settings([MarshalAs(UnmanagedType.Interface)] out ICoreWebView2Settings settings);
    [PreserveSig] int get_Source(out IntPtr uri);
    [PreserveSig] int Navigate([MarshalAs(UnmanagedType.LPWStr)] string uri);
    [PreserveSig] int NavigateToString([MarshalAs(UnmanagedType.LPWStr)] string htmlContent);
    [PreserveSig] int add_NavigationStarting(IntPtr eventHandler, out long token);
    [PreserveSig] int remove_NavigationStarting(long token);
    [PreserveSig] int add_ContentLoading(IntPtr eventHandler, out long token);
    [PreserveSig] int remove_ContentLoading(long token);
    [PreserveSig] int add_SourceChanged(IntPtr eventHandler, out long token);
    [PreserveSig] int remove_SourceChanged(long token);
    [PreserveSig] int add_HistoryChanged(IntPtr eventHandler, out long token);
    [PreserveSig] int remove_HistoryChanged(long token);
    [PreserveSig] int add_NavigationCompleted(IntPtr eventHandler, out long token);
    [PreserveSig] int remove_NavigationCompleted(long token);
    [PreserveSig] int add_FrameNavigationStarting(IntPtr eventHandler, out long token);
    [PreserveSig] int remove_FrameNavigationStarting(long token);
    [PreserveSig] int add_FrameNavigationCompleted(IntPtr eventHandler, out long token);
    [PreserveSig] int remove_FrameNavigationCompleted(long token);
    [PreserveSig] int add_ScriptDialogOpening(IntPtr eventHandler, out long token);
    [PreserveSig] int remove_ScriptDialogOpening(long token);
    [PreserveSig] int add_PermissionRequested(IntPtr eventHandler, out long token);
    [PreserveSig] int remove_PermissionRequested(long token);
    [PreserveSig] int add_ProcessFailed(IntPtr eventHandler, out long token);
    [PreserveSig] int remove_ProcessFailed(long token);
    [PreserveSig] int AddScriptToExecuteOnDocumentCreated([MarshalAs(UnmanagedType.LPWStr)] string javaScript, IntPtr handler);
    [PreserveSig] int RemoveScriptToExecuteOnDocumentCreated([MarshalAs(UnmanagedType.LPWStr)] string id);
    [PreserveSig] int ExecuteScript([MarshalAs(UnmanagedType.LPWStr)] string javaScript, IntPtr handler);
    [PreserveSig] int CapturePreview(int imageFormat, IntPtr imageStream, IntPtr handler);
    [PreserveSig] int Reload();
    [PreserveSig] int PostWebMessageAsJson([MarshalAs(UnmanagedType.LPWStr)] string webMessageAsJson);
    [PreserveSig] int PostWebMessageAsString([MarshalAs(UnmanagedType.LPWStr)] string webMessageAsString);
    [PreserveSig] int add_WebMessageReceived(IntPtr handler, out long token);
    [PreserveSig] int remove_WebMessageReceived(long token);
    [PreserveSig] int CallDevToolsProtocolMethod([MarshalAs(UnmanagedType.LPWStr)] string methodName, [MarshalAs(UnmanagedType.LPWStr)] string parametersAsJson, [MarshalAs(UnmanagedType.Interface)] ICoreWebView2CallDevToolsProtocolMethodCompletedHandler handler);
    [PreserveSig] int get_BrowserProcessId(out uint value);
    [PreserveSig] int get_CanGoBack(out int canGoBack);
    [PreserveSig] int get_CanGoForward(out int canGoForward);
    [PreserveSig] int GoBack();
    [PreserveSig] int GoForward();
    [PreserveSig] int GetDevToolsProtocolEventReceiver([MarshalAs(UnmanagedType.LPWStr)] string eventName, out IntPtr receiver);
    [PreserveSig] int Stop();
    [PreserveSig] int add_NewWindowRequested([MarshalAs(UnmanagedType.Interface)] ICoreWebView2NewWindowRequestedEventHandler eventHandler, out long token);
    [PreserveSig] int remove_NewWindowRequested(long token);
    [PreserveSig] int add_DocumentTitleChanged(IntPtr eventHandler, out long token);
    [PreserveSig] int remove_DocumentTitleChanged(long token);
    [PreserveSig] int get_DocumentTitle(out IntPtr title);
    [PreserveSig] int AddHostObjectToScript([MarshalAs(UnmanagedType.LPWStr)] string name, [In] ref object rawObject);
    [PreserveSig] int RemoveHostObjectFromScript([MarshalAs(UnmanagedType.LPWStr)] string name);
    [PreserveSig] int OpenDevToolsWindow();
    [PreserveSig] int add_ContainsFullScreenElementChanged(IntPtr eventHandler, out long token);
    [PreserveSig] int remove_ContainsFullScreenElementChanged(long token);
    [PreserveSig] int get_ContainsFullScreenElement(out int containsFullScreenElement);
    [PreserveSig] int add_WebResourceRequested(IntPtr eventHandler, out long token);
    [PreserveSig] int remove_WebResourceRequested(long token);
    [PreserveSig] int AddWebResourceRequestedFilter([MarshalAs(UnmanagedType.LPWStr)] string uri, int resourceContext);
    [PreserveSig] int RemoveWebResourceRequestedFilter([MarshalAs(UnmanagedType.LPWStr)] string uri, int resourceContext);
    [PreserveSig] int add_WindowCloseRequested([MarshalAs(UnmanagedType.Interface)] ICoreWebView2WindowCloseRequestedEventHandler eventHandler, out long token);
    [PreserveSig] int remove_WindowCloseRequested(long token);
    // ICoreWebView2_2 (+7 methods)
    [PreserveSig] int add_WebResourceResponseReceived(IntPtr eventHandler, out long token);
    [PreserveSig] int remove_WebResourceResponseReceived(long token);
    [PreserveSig] int NavigateWithWebResourceRequest(IntPtr request);
    [PreserveSig] int add_DOMContentLoaded(IntPtr eventHandler, out long token);
    [PreserveSig] int remove_DOMContentLoaded(long token);
    [PreserveSig] int get_CookieManager(out IntPtr cookieManager);
    [PreserveSig] int get_Environment(out IntPtr environment);
    // ICoreWebView2_3 (+5 methods)
    [PreserveSig] int TrySuspend(IntPtr handler);
    [PreserveSig] int Resume();
    [PreserveSig] int get_IsSuspended(out int isSuspended);
    [PreserveSig] int SetVirtualHostNameToFolderMapping([MarshalAs(UnmanagedType.LPWStr)] string hostName, [MarshalAs(UnmanagedType.LPWStr)] string folderPath, int accessKind);
    [PreserveSig] int ClearVirtualHostNameToFolderMapping([MarshalAs(UnmanagedType.LPWStr)] string hostName);
    // ICoreWebView2_4 (+4 methods)
    [PreserveSig] int add_FrameCreated(IntPtr eventHandler, out long token);
    [PreserveSig] int remove_FrameCreated(long token);
    [PreserveSig] int add_DownloadStarting([MarshalAs(UnmanagedType.Interface)] ICoreWebView2DownloadStartingEventHandler eventHandler, out long token);
    [PreserveSig] int remove_DownloadStarting(long token);
}

public class HiddenHostForm : Form {
    protected override bool ShowWithoutActivation { get { return true; } }
    protected override CreateParams CreateParams {
        get {
            CreateParams cp = base.CreateParams;
            cp.ExStyle |= 0x00000080 | 0x08000000;
            return cp;
        }
    }
}

public class OffscreenSlot :
    ICoreWebView2CreateCoreWebView2ControllerCompletedHandler,
    ICoreWebView2NewWindowRequestedEventHandler,
    ICoreWebView2DownloadStartingEventHandler,
    ICoreWebView2WindowCloseRequestedEventHandler,
    ICoreWebView2CallDevToolsProtocolMethodCompletedHandler
{
    public HiddenHostForm Form;
    public string TargetId;
    public ICoreWebView2Controller Controller;
    public ICoreWebView2 WebView;
    public string InitialUrl;
    public ManualResetEvent ReadySignal;
    public ICoreWebView2NewWindowRequestedEventArgs PendingPopupArgs;
    public ICoreWebView2Deferral PendingDeferral;

    public int Invoke(int errorCode, ICoreWebView2Controller createdController) {
        if (errorCode != 0 || createdController == null) {
            Program.LogMsg("Controller creation failed: 0x" + errorCode.ToString("X8"));
            if (PendingDeferral != null) {
                try { PendingPopupArgs.put_Handled(1); PendingDeferral.Complete(); } catch {}
            }
            if (ReadySignal != null) ReadySignal.Set();
            return 0;
        }

        Controller = createdController;
        tagRECT rc = new tagRECT();
        rc.left = 0; rc.top = 0; rc.right = 2560; rc.bottom = 1600;
        Controller.put_Bounds(rc);
        Controller.put_IsVisible(1);

        ICoreWebView2 wv;
        if (Controller.get_CoreWebView2(out wv) == 0 && wv != null) {
            WebView = wv;
            // Disable the native WebView2 context menu at the control level for every slot.
            ICoreWebView2Settings settings;
            int settingsHr = wv.get_Settings(out settings);
            if (settingsHr == 0 && settings != null) {
                settingsHr = settings.put_AreDefaultContextMenusEnabled(0);
            }
            if (settingsHr != 0) {
                Program.LogMsg("Could not disable WebView2 default context menus: 0x" + settingsHr.ToString("X8"));
            }
            long tok;
            WebView.add_NewWindowRequested(this, out tok);
            long closeTok;
            WebView.add_WindowCloseRequested(this, out closeTok);
            WebView.CallDevToolsProtocolMethod("Target.getTargetInfo", "{}", this);
            try {
                ICoreWebView2_4 wv4 = wv as ICoreWebView2_4;
                if (wv4 != null) {
                    long dlTok;
                    wv4.add_DownloadStarting(this, out dlTok);
                }
            } catch (Exception ex) {
                Program.LogMsg("ICoreWebView2_4 note: " + ex.Message);
            }

            if (PendingPopupArgs != null && PendingDeferral != null) {
                PendingPopupArgs.put_NewWindow(WebView);
                PendingPopupArgs.put_Handled(1);
                PendingDeferral.Complete();
                PendingPopupArgs = null;
                PendingDeferral = null;
                Program.LogMsg("Intercepted popup into off-screen surface (zero host window)");
            } else if (!string.IsNullOrEmpty(InitialUrl)) {
                WebView.Navigate(InitialUrl);
            }
        }

        // The first blank controller owns the default shared profile. Install
        // once before advertising readiness or allowing any guest target.
        if (ReadySignal != null && !string.IsNullOrEmpty(Program.AdblockPath) && !Program.AdblockInstalled) {
            if (WebView == null) Program.AdblockFailure("No WebView2 controller");
            else Program.InstallAdblock(WebView, ReadySignal);
            return 0;
        }
        if (ReadySignal != null) ReadySignal.Set();
        return 0;
    }

    public int Invoke(ICoreWebView2 sender, ICoreWebView2NewWindowRequestedEventArgs args) {
        try {
            ICoreWebView2Deferral deferral;
            int hr = args.GetDeferral(out deferral);
            if (hr != 0 || deferral == null) {
                args.put_Handled(1);
                return 0;
            }
            Program.SpawnPopupSlotOnUiThread(args, deferral);
        } catch (Exception ex) {
            Program.LogMsg("NewWindowRequested exception: " + ex.Message);
            try { args.put_Handled(1); } catch {}
        }
        return 0;
    }

    public int Invoke(int errorCode, string result) {
        if (errorCode == 0 && result != null) {
            var match = System.Text.RegularExpressions.Regex.Match(result, "\"targetId\"\\s*:\\s*\"([^\"]+)\"");
            if (match.Success) TargetId = match.Groups[1].Value;
        }
        return 0;
    }

    public void CloseSlot() {
        try { if (Controller != null) Controller.Close(); } catch {}
        try { if (Form != null) Form.Close(); } catch {}
        Program.ForgetSlot(this);
        WebView = null; Controller = null; Form = null;
    }

    public int Invoke(ICoreWebView2 sender, IntPtr args) { CloseSlot(); return 0; }

    public int Invoke(ICoreWebView2 sender, ICoreWebView2DownloadStartingEventArgs args) {
        try {
            args.put_Handled(1);
        } catch {}
        return 0;
    }
}

public class Program : ICoreWebView2CreateCoreWebView2EnvironmentCompletedHandler {
    [DllImport("kernel32.dll", CharSet = CharSet.Unicode, SetLastError = true)]
    static extern IntPtr LoadLibraryW(string lpFileName);

    [DllImport("kernel32.dll", CharSet = CharSet.Ansi, SetLastError = true)]
    static extern IntPtr GetProcAddress(IntPtr hModule, string procName);

    [DllImport("user32.dll")]
    static extern bool SetProcessDPIAware();

    [UnmanagedFunctionPointer(CallingConvention.StdCall)]
    delegate int CreateWebViewEnvironmentWithOptionsInternalDelegate(
        byte checkRunningInstance,
        int runtimeType,
        [MarshalAs(UnmanagedType.LPWStr)] string userDataDir,
        IntPtr environmentOptions,
        [MarshalAs(UnmanagedType.Interface)] ICoreWebView2CreateCoreWebView2EnvironmentCompletedHandler handler);

    static HiddenHostForm _rootForm;
    static ICoreWebView2Environment _env;
    static readonly ManualResetEvent _envReady = new ManualResetEvent(false);
    static readonly List<OffscreenSlot> _slots = new List<OffscreenSlot>();
    static Program _self;
    static string _logPath;
    static int _ctrlPort;
    public static string AdblockPath, AdblockReadyFile;
    public static bool AdblockInstalled;
    static AdblockEnvironmentOptions _adblockOptions;
    static AdblockInstallHandler _adblockHandler;

    public static void AdblockFailure(string reason) {
        LogMsg("Browservice adblock: " + reason);
        Environment.Exit(7);
    }

    // Only the two required methods of these long, versioned COM interfaces
    // are called. Slot counts include the 3 IUnknown entries and all inherited
    // methods (WebView2 SDK ICoreWebView2_13 and ICoreWebView2Profile7).
    [UnmanagedFunctionPointer(CallingConvention.StdCall)]
    delegate int GetProfileDelegate(IntPtr self, out IntPtr profile);
    [UnmanagedFunctionPointer(CallingConvention.StdCall)]
    delegate int AddExtensionDelegate(IntPtr self, [MarshalAs(UnmanagedType.LPWStr)] string path, IntPtr handler);

    static IntPtr MethodAt(IntPtr self, int slot) {
        return Marshal.ReadIntPtr(Marshal.ReadIntPtr(self), slot * IntPtr.Size);
    }

    public static void InstallAdblock(ICoreWebView2 webview, ManualResetEvent ready) {
        IntPtr unk = IntPtr.Zero, wv13 = IntPtr.Zero, profile = IntPtr.Zero, profile7 = IntPtr.Zero, handler = IntPtr.Zero;
        try {
            unk = Marshal.GetIUnknownForObject(webview);
            Guid wv13Id = new Guid("F75F09A8-667E-4983-88D6-C8773F315E84");
            Marshal.ThrowExceptionForHR(Marshal.QueryInterface(unk, ref wv13Id, out wv13));
            // 3 + 58 + 7 + 5 + 4 + 2 + 1 + 1 + 7 + 9 + 2 + 3 + 3 = 105.
            var getProfile = (GetProfileDelegate)Marshal.GetDelegateForFunctionPointer(MethodAt(wv13, 105), typeof(GetProfileDelegate));
            Marshal.ThrowExceptionForHR(getProfile(wv13, out profile));
            if (profile == IntPtr.Zero) throw new InvalidOperationException("No WebView2 profile");
            Guid profile7Id = new Guid("7B4C7906-A1AA-4CB4-B723-DB09F813D541");
            Marshal.ThrowExceptionForHR(Marshal.QueryInterface(profile, ref profile7Id, out profile7));
            // 3 + 7 + 3 + 2 + 2 + 1 + 4 = 22.
            var addExtension = (AddExtensionDelegate)Marshal.GetDelegateForFunctionPointer(MethodAt(profile7, 22), typeof(AddExtensionDelegate));
            _adblockHandler = new AdblockInstallHandler(ready);
            handler = Marshal.GetComInterfaceForObject(_adblockHandler, typeof(ICoreWebView2ProfileAddBrowserExtensionCompletedHandler));
            Marshal.ThrowExceptionForHR(addExtension(profile7, AdblockPath, handler));
        } catch (Exception ex) {
            AdblockFailure("Unable to install extension (a current WebView2 Runtime is required): " + ex.Message);
        } finally {
            if (handler != IntPtr.Zero) Marshal.Release(handler);
            if (profile7 != IntPtr.Zero) Marshal.Release(profile7);
            if (profile != IntPtr.Zero) Marshal.Release(profile);
            if (wv13 != IntPtr.Zero) Marshal.Release(wv13);
            if (unk != IntPtr.Zero) Marshal.Release(unk);
        }
    }

    public static void ForgetSlot(OffscreenSlot slot) { lock (_slots) { _slots.Remove(slot); } }

    public static void LogMsg(string msg) {
        try {
            if (_logPath != null) File.AppendAllText(_logPath, DateTime.UtcNow.ToString("o") + " " + msg + "\r\n");
        } catch {}
        Console.Error.WriteLine(msg);
    }

    static HiddenHostForm CreateOffscreenForm() {
        HiddenHostForm f = new HiddenHostForm();
        f.FormBorderStyle = FormBorderStyle.None;
        f.ShowInTaskbar = false;
        f.StartPosition = FormStartPosition.Manual;
        f.Bounds = new Rectangle(-5000, -5000, 2560, 1600);
        IntPtr h = f.Handle;
        f.Show();
        return f;
    }

    public static OffscreenSlot CreateNormalSlotOnUiThread(string initialUrl, ManualResetEvent doneSignal) {
        OffscreenSlot slot = new OffscreenSlot();
        slot.Form = CreateOffscreenForm();
        slot.InitialUrl = initialUrl;
        slot.ReadySignal = doneSignal;
        lock (_slots) { _slots.Add(slot); }
        int hr = _env.CreateCoreWebView2Controller(slot.Form.Handle, slot);
        if (hr != 0) {
            LogMsg("CreateCoreWebView2Controller failed: 0x" + hr.ToString("X8"));
            if (doneSignal != null) doneSignal.Set();
        }
        return slot;
    }

    public static void SpawnPopupSlotOnUiThread(ICoreWebView2NewWindowRequestedEventArgs args, ICoreWebView2Deferral deferral) {
        OffscreenSlot slot = new OffscreenSlot();
        slot.Form = CreateOffscreenForm();
        slot.PendingPopupArgs = args;
        slot.PendingDeferral = deferral;
        lock (_slots) { _slots.Add(slot); }
        int hr = _env.CreateCoreWebView2Controller(slot.Form.Handle, slot);
        if (hr != 0) {
            LogMsg("Popup CreateCoreWebView2Controller failed: 0x" + hr.ToString("X8"));
            try { args.put_Handled(1); deferral.Complete(); } catch {}
        }
    }

    public int Invoke(int errorCode, ICoreWebView2Environment createdEnvironment) {
        if (errorCode != 0 || createdEnvironment == null) {
            LogMsg("Environment creation failed: 0x" + errorCode.ToString("X8"));
            _envReady.Set();
            Application.ExitThread();
            return 0;
        }
        _env = createdEnvironment;
        CreateNormalSlotOnUiThread("about:blank", _envReady);
        return 0;
    }

    static void ControlLoop() {
        try {
            TcpListener listener = new TcpListener(IPAddress.Loopback, _ctrlPort);
            listener.Start();
            LogMsg("Control server listening on 127.0.0.1:" + _ctrlPort);
            while (true) {
                TcpClient client = listener.AcceptTcpClient();
                ThreadPool.QueueUserWorkItem(delegate(object state) {
                    HandleControlClient((TcpClient)state);
                }, client);
            }
        } catch (Exception ex) {
            LogMsg("ControlLoop stopped: " + ex.Message);
        }
    }

    static void HandleControlClient(TcpClient client) {
        try {
            client.NoDelay = true;
            using (NetworkStream ns = client.GetStream())
            using (StreamReader sr = new StreamReader(ns, Encoding.UTF8))
            using (StreamWriter sw = new StreamWriter(ns, new UTF8Encoding(false))) {
                sw.AutoFlush = true;
                string line = sr.ReadLine();
                if (line != null && line.StartsWith("NEW\t")) {
                    string url = line.Substring(4).Trim();
                    _envReady.WaitOne(10000);
                    if (_env == null) {
                        sw.WriteLine("ERR\tno_env");
                        return;
                    }
                    ManualResetEvent done = new ManualResetEvent(false);
                    _rootForm.BeginInvoke((MethodInvoker)delegate {
                        CreateNormalSlotOnUiThread(url, done);
                    });
                    done.WaitOne(10000);
                    sw.WriteLine("OK");
                } else if (line != null && line.StartsWith("CLOSE\t")) {
                    string id = line.Substring(6).Trim();
                    bool found = false;
                    ManualResetEvent done = new ManualResetEvent(false);
                    _rootForm.BeginInvoke((MethodInvoker)delegate {
                        OffscreenSlot slot = null;
                        lock (_slots) { slot = _slots.Find(x => x.TargetId == id); }
                        if (slot != null) { found = true; slot.CloseSlot(); }
                        done.Set();
                    });
                    done.WaitOne(5000);
                    sw.WriteLine(found ? "OK" : "ERR\tunknown_target");
                } else {
                    sw.WriteLine("OK");
                }
            }
        } catch (Exception ex) {
            LogMsg("HandleControlClient error: " + ex.Message);
        } finally {
            try { client.Close(); } catch {}
        }
    }

    [DllImport("kernel32.dll", SetLastError = true)]
    static extern IntPtr OpenProcess(uint access, bool inheritHandle, uint processId);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool GetProcessTimes(IntPtr process, out long creation, out long exit, out long kernel, out long user);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern uint WaitForSingleObject(IntPtr handle, uint milliseconds);
    [DllImport("kernel32.dll", SetLastError = true)]
    static extern bool CloseHandle(IntPtr handle);

    // Acquire and validate once: a Windows process handle remains associated
    // with the original process even when its PID is later reused.
    static IntPtr OpenParent(uint pid, long expectedCreation) {
        const uint SYNCHRONIZE = 0x00100000;
        const uint QUERY_LIMITED_INFORMATION = 0x1000;
        IntPtr h = OpenProcess(SYNCHRONIZE | QUERY_LIMITED_INFORMATION, false, pid);
        if (h == IntPtr.Zero) return IntPtr.Zero;
        long created, exited, kernel, user;
        if (!GetProcessTimes(h, out created, out exited, out kernel, out user) ||
            created != expectedCreation || WaitForSingleObject(h, 0) != 0x102) {
            CloseHandle(h);
            return IntPtr.Zero;
        }
        return h;
    }

    static void WatchParent(object value) {
        IntPtr parent = (IntPtr)value;
        // Both a signaled parent handle and WAIT_FAILED are fail-closed.
        WaitForSingleObject(parent, 0xffffffff);
        CloseHandle(parent);
        // No process-name sweeping: unrelated Edge instances are untouched.
        Environment.Exit(0);
    }

    [STAThread]
    public static int Main(string[] args) {
        if (args.Length < 6) return 2;
        uint parentPid;
        long parentCreated;
        if (!uint.TryParse(args[4], out parentPid) || parentPid == 0 ||
            !long.TryParse(args[5], out parentCreated)) return 2;
        IntPtr parent = OpenParent(parentPid, parentCreated);
        if (parent == IntPtr.Zero) return 3;
        Thread parentWatch = new Thread(WatchParent);
        parentWatch.IsBackground = true;
        parentWatch.Start(parent);
        string dllPath = args[0];
        string userDataDir = args[1];
        string cdpPort = args[2];
        _ctrlPort = int.Parse(args[3]);
        _logPath = Path.Combine(userDataDir, "wv2-host.log");
        AdblockPath = args.Length > 6 ? args[6] : null;
        AdblockReadyFile = Path.Combine(userDataDir, "retroweb-adblock-ready");

        try {
            try { SetProcessDPIAware(); } catch {}

            Environment.SetEnvironmentVariable(
                "WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS",
                "--remote-debugging-port=" + cdpPort +
                " --remote-allow-origins=*" +
                " --force-device-scale-factor=1" +
                " --high-dpi-support=1" +
                " --disable-popup-blocking" +
                " --no-first-run --no-default-browser-check" +
                " --disable-background-timer-throttling" +
                " --disable-backgrounding-occluded-windows" +
                " --disable-renderer-backgrounding" +
                " --autoplay-policy=no-user-gesture-required"
            );

            IntPtr hMod = LoadLibraryW(dllPath);
            if (hMod == IntPtr.Zero) {
                LogMsg("LoadLibraryW failed: " + Marshal.GetLastWin32Error());
                return 3;
            }
            IntPtr pFn = GetProcAddress(hMod, "CreateWebViewEnvironmentWithOptionsInternal");
            if (pFn == IntPtr.Zero) {
                LogMsg("GetProcAddress failed");
                return 4;
            }
            var createEnv = (CreateWebViewEnvironmentWithOptionsInternalDelegate)Marshal.GetDelegateForFunctionPointer(
                pFn, typeof(CreateWebViewEnvironmentWithOptionsInternalDelegate));

            _rootForm = CreateOffscreenForm();

            Thread ctrlThread = new Thread(ControlLoop);
            ctrlThread.IsBackground = true;
            ctrlThread.Start();

            _self = new Program();
            IntPtr options = IntPtr.Zero;
            int hr;
            try {
                if (!string.IsNullOrEmpty(AdblockPath)) {
                    _adblockOptions = new AdblockEnvironmentOptions();
                    options = Marshal.GetComInterfaceForObject(_adblockOptions, typeof(ICoreWebView2EnvironmentOptions));
                }
                hr = createEnv(1, 0, userDataDir, options, _self);
            } finally {
                if (options != IntPtr.Zero) Marshal.Release(options);
            }
            if (hr != 0) {
                LogMsg("CreateWebViewEnvironmentWithOptionsInternal failed: 0x" + hr.ToString("X8"));
                return 5;
            }

            Application.Run(_rootForm);
            return 0;
        } catch (Exception ex) {
            LogMsg("Fatal exception: " + ex.ToString());
            return 6;
        }
    }
}
"#;

#[derive(Debug, Deserialize)]
struct CdpTargetInfo {
    id: String,
    #[serde(rename = "type", default)]
    target_type: String,
    #[serde(default)]
    url: String,
    #[serde(rename = "webSocketDebuggerUrl")]
    ws_url: Option<String>,
}

#[derive(Clone)]
struct FrameSnapshot {
    seq: u64,
    jpeg: Arc<Vec<u8>>,
    width: u32,
    height: u32,
}

#[derive(Default)]
struct TabMeta {
    current_url: String,
    last_requested_url: String,
    title: String,
}

#[derive(Debug, Clone)]
struct PopupDescriptor {
    wid: String,
    target_url: String,
    width: Option<u32>,
    height: Option<u32>,
}

#[derive(Debug, Clone)]
struct DownloadNotice {
    guid: String,
    filename: String,
}

struct DownloadRecord {
    filename: String,
    file_path: Arc<RwLock<PathBuf>>,
    progress_tx: watch::Sender<StreamDlProgress>,
    progress_rx: watch::Receiver<StreamDlProgress>,
    notified: AtomicBool,
    created_at: Instant,
    owner: std::sync::Mutex<Option<Arc<std::sync::Mutex<Instant>>>>,
}

enum WorkerCmd {
    Close,
    EnsureViewport {
        w: u32,
        h: u32,
    },
    Navigate {
        url: String,
    },
    RequestScreenshot,
    Mouse {
        ev_type: &'static str,
        x: i32,
        y: i32,
        button: &'static str,
        buttons: i32,
        click_count: i32,
        delta_x: f64,
        delta_y: f64,
        modifiers: i32,
    },
    Key {
        ev_type: &'static str,
        key: String,
        code: String,
        text: String,
        vk: i32,
        modifiers: i32,
    },
    Char {
        ch: char,
        modifiers: i32,
    },
    InsertText {
        text: String,
    },
    ClipboardOp {
        cut: bool,
        reply: oneshot::Sender<String>,
    },
}

struct TabHandle {
    target_id: String,
    opener_wid: Option<String>,
    client_connected: Arc<AtomicBool>,
    cmd_tx: mpsc::UnboundedSender<WorkerCmd>,
    frame_rx: watch::Receiver<FrameSnapshot>,
    meta: Arc<RwLock<TabMeta>>,
    pending_popups: Arc<Mutex<VecDeque<PopupDescriptor>>>,
    pending_downloads: Arc<Mutex<VecDeque<DownloadNotice>>>,
    popup_notify: Arc<Notify>,
    last_used: Arc<std::sync::Mutex<Instant>>,
    last_stream_seq: std::sync::Mutex<HashMap<String, u64>>,
    ppp_streams: std::sync::Mutex<crate::browservice_ppp_delta::Streams>,
}

impl TabHandle {
    fn touch(&self) {
        if let Ok(mut t) = self.last_used.lock() {
            *t = Instant::now();
        }
    }

    fn mark_client_connected(&self) {
        self.client_connected.store(true, Ordering::Relaxed);
        self.touch();
    }

    fn is_alive(&self) -> bool {
        !self.cmd_tx.is_closed()
    }

    fn snapshot_meta(&self) -> (String, String, String) {
        if let Ok(m) = self.meta.read() {
            (
                m.current_url.clone(),
                m.last_requested_url.clone(),
                m.title.clone(),
            )
        } else {
            (String::new(), String::new(), String::new())
        }
    }

    fn set_last_requested_url(&self, url: &str) {
        if let Ok(mut m) = self.meta.write() {
            m.last_requested_url = url.to_string();
        }
    }

    async fn drain_popups(&self) -> Vec<PopupDescriptor> {
        let mut q = self.pending_popups.lock().await;
        q.drain(..).collect()
    }

    async fn drain_downloads(&self) -> Vec<DownloadNotice> {
        let mut q = self.pending_downloads.lock().await;
        q.drain(..).collect()
    }
}

struct HeadlessInstance {
    child: Child,
    cdp_port: u16,
    wv2_ctrl_port: Option<u16>,
    browser_ws_url: Option<String>,
    download_dir: PathBuf,
    profile_dir: PathBuf,
    active_backend: BrowserBackendInfo,
}

impl Drop for HeadlessInstance {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.download_dir);
        // A later launch also uses a new isolated directory even if Windows
        // still has a file open and removal must wait until next startup.
        let _ = std::fs::remove_dir_all(&self.profile_dir);
    }
}

#[derive(Clone)]
pub struct BrowserviceEngine {
    candidates: Vec<BrowserBackendInfo>,
    active_backend_label: Arc<RwLock<Option<String>>>,
    profile_dir: PathBuf,
    adblock_dir: PathBuf,
    instance: Arc<Mutex<Option<HeadlessInstance>>>,
    windows: Arc<Mutex<HashMap<String, Arc<TabHandle>>>>,
    claimed_targets: Arc<Mutex<HashSet<String>>>,
    downloads: Arc<Mutex<HashMap<String, Arc<DownloadRecord>>>>,
    http_client: reqwest::Client,
    lifecycle_gate: Arc<Mutex<()>>,
    last_activity: Arc<std::sync::Mutex<Instant>>,
    reaper_started: Arc<AtomicBool>,
    tab_idle: Duration,
    browser_idle: Duration,
}

// Short timeouts are only compiled into debug builds for deterministic tests.
fn lifecycle_duration(test_env: &str, default_secs: u64) -> Duration {
    #[cfg(debug_assertions)]
    if let Some(ms) = std::env::var(test_env).ok().and_then(|v| v.parse::<u64>().ok()).filter(|&v| v >= 500) {
        return Duration::from_millis(ms);
    }
    let _ = test_env;
    Duration::from_secs(default_secs)
}

static POPUP_SEQ: AtomicU64 = AtomicU64::new(1);
static SLOT_SEQ: AtomicU64 = AtomicU64::new(1);

impl BrowserviceEngine {
    pub fn new(data_dir: &Path, http_client: reqwest::Client) -> Self {
        let candidates = discover_browser_candidates(None);
        let initial_label = candidates
            .first()
            .map(|b| format!("{} ({})", b.display_name, b.executable.display()));
        let profile_dir = data_dir.join("cache").join("browservice_profile");
        let adblock_dir = data_dir.join("adblock");
        if let Err(e) = seed_adblock_readme(&adblock_dir) {
            warn!("Unable to initialize optional Browservice adblock directory {}: {e}", adblock_dir.display());
        }

        Self {
            candidates,
            active_backend_label: Arc::new(RwLock::new(initial_label)),
            profile_dir,
            adblock_dir,
            instance: Arc::new(Mutex::new(None)),
            windows: Arc::new(Mutex::new(HashMap::new())),
            claimed_targets: Arc::new(Mutex::new(HashSet::new())),
            downloads: Arc::new(Mutex::new(HashMap::new())),
            http_client,
            lifecycle_gate: Arc::new(Mutex::new(())),
            last_activity: Arc::new(std::sync::Mutex::new(Instant::now())),
            reaper_started: Arc::new(AtomicBool::new(false)),
            tab_idle: lifecycle_duration("RETROWEB_TEST_TAB_IDLE_MS", 30),
            browser_idle: lifecycle_duration("RETROWEB_TEST_BROWSER_IDLE_MS", 600),
        }
    }

    async fn close_wv2_target(ctrl_port: u16, target: &str) -> bool {
        let task = async {
            let mut stream = TcpStream::connect(("127.0.0.1", ctrl_port)).await.ok()?;
            stream.write_all(format!("CLOSE\t{target}\n").as_bytes()).await.ok()?;
            let mut reply = String::new();
            BufReader::new(stream).read_line(&mut reply).await.ok()?;
            Some(reply.trim() == "OK")
        };
        tokio::time::timeout(Duration::from_secs(3), task).await.ok().flatten().unwrap_or(false)
    }

    fn start_reaper(&self) {
        if self.reaper_started.swap(true, Ordering::AcqRel) { return; }
        let engine = self.clone();
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(1));
            loop {
                tick.tick().await;
                let _gate = engine.lifecycle_gate.lock().await;
                let mut wins = engine.windows.lock().await;
                let mut expired = Vec::new();
                for (wid, tab) in wins.iter() {
                    if let Ok(t) = tab.last_used.lock() {
                        if let Ok(mut all) = engine.last_activity.lock() { if *t > *all { *all = *t; } }
                        if t.elapsed() >= engine.tab_idle { expired.push(wid.clone()); }
                    }
                }
                let mut targets = Vec::new();
                for wid in expired { if let Some(tab) = wins.remove(&wid) { targets.push(tab); } }
                drop(wins);
                let mut instance = engine.instance.lock().await;
                if let Some(inst) = instance.as_ref() {
                    for tab in targets {
                        let target = &tab.target_id;
                        if let Some(ctrl) = inst.wv2_ctrl_port {
                            if !Self::close_wv2_target(ctrl, target).await {
                                // Older runtimes may not report Target.getTargetInfo.
                                // Page.close reaches the WindowCloseRequested handler.
                                let _ = tab.cmd_tx.send(WorkerCmd::Close);
                            }
                            engine.claimed_targets.lock().await.remove(target);
                            continue;
                        }
                        let url = format!("http://127.0.0.1:{}/json/close/{}", inst.cdp_port, target);
                        match tokio::time::timeout(Duration::from_secs(2), engine.http_client.get(url).send()).await {
                            Ok(Ok(r)) if r.status().is_success() => { engine.claimed_targets.lock().await.remove(target); },
                            _ => {
                                warn!("HTTP close failed for idle Browservice target {target}; trying CDP Page.close");
                                let _ = tab.cmd_tx.send(WorkerCmd::Close);
                                engine.claimed_targets.lock().await.remove(target);
                            },
                        }
                    }
                }
                let idle = engine.last_activity.lock().map(|t| t.elapsed() >= engine.browser_idle).unwrap_or(false);
                if idle && instance.is_some() {
                    info!("Stopping Browservice browser after 10 minutes without client activity");
                    *instance = None;
                    engine.claimed_targets.lock().await.clear();
                    engine.downloads.lock().await.clear();
                    engine.windows.lock().await.clear();
                }
            }
        });
    }

    pub fn is_available(&self) -> bool {
        !self.candidates.is_empty()
    }

    /// Start/check the host browser before sending a guest to the virtual viewport.
    /// If startup fails, the caller can fall back to its raw upstream route.
    pub async fn ensure_runtime_ready(&self) -> bool {
        self.start_reaper();
        let _gate = self.lifecycle_gate.lock().await;
        if let Ok(mut t) = self.last_activity.lock() { *t = Instant::now(); }
        match self.ensure_running_cdp().await {
            Ok(_) => true,
            Err(error) => {
                warn!("Browservice runtime unavailable; allowing raw-live fallback: {error:#}");
                false
            }
        }
    }

    pub fn runtime_label(&self) -> String {
        if let Ok(guard) = self.active_backend_label.read() {
            if let Some(lbl) = guard.as_ref() {
                return lbl.clone();
            }
        }
        match self.candidates.first() {
            Some(b) => format!("{} ({})", b.display_name, b.executable.display()),
            None => "Unavailable (install Edge WebView2, Edge, Chrome, or Chromium)".to_string(),
        }
    }

    async fn ensure_running_cdp(&self) -> Result<(u16, Option<u16>, PathBuf)> {
        let mut guard = self.instance.lock().await;
        if let Some(inst) = guard.as_mut() {
            match inst.child.try_wait() {
                Ok(None) => {
                    return Ok((inst.cdp_port, inst.wv2_ctrl_port, inst.download_dir.clone()));
                }
                Ok(Some(status)) => {
                    warn!("Browservice headless browser exited ({status}); restarting...");
                    *guard = None;
                    self.windows.lock().await.clear();
                    self.claimed_targets.lock().await.clear();
                    self.downloads.lock().await.clear();
                }
                Err(_) => {
                    *guard = None;
                    self.windows.lock().await.clear();
                    self.claimed_targets.lock().await.clear();
                    self.downloads.lock().await.clear();
                }
            }
        }

        if self.candidates.is_empty() {
            return Err(anyhow!(
                "No headless browser runtime (Edge WebView2 / Edge / Chrome / Chromium) found on host"
            ));
        }

        std::fs::create_dir_all(&self.profile_dir)?;
        // Re-read on every new backend process, including idle restarts.
        let adblock = find_adblock_extension(&self.adblock_dir)?;

        let mut errors = Vec::new();
        for backend in &self.candidates {
            let cdp_port = allocate_ephemeral_loopback_port()?;
            match spawn_candidate_browser(
                backend,
                &self.profile_dir,
                adblock.as_deref(),
                cdp_port,
                &self.http_client,
            ).await
            {
                Ok(inst) => {
                    let ctrl = inst.wv2_ctrl_port;
                    // A WebView2 environment shuts its browser down when its
                    // final controller closes. Reserve the host's initial blank
                    // controller as a sentinel for the 10-minute browser timer;
                    // client tabs get separate controllers and can close safely.
                    if ctrl.is_some() {
                        if let Err(e) = self.reserve_webview_sentinel(cdp_port).await {
                            warn!("Unable to reserve WebView2 sentinel: {e:#}");
                            errors.push(format!("{}: {e}", backend.display_name));
                            drop(inst);
                            continue;
                        }
                    }
                    let dl_dir = inst.download_dir.clone();
                    let label = format!(
                        "{} ({})",
                        inst.active_backend.display_name,
                        inst.active_backend.executable.display()
                    );
                    if let Ok(mut lbl) = self.active_backend_label.write() {
                        *lbl = Some(label.clone());
                    }
                    if let Some(ref bws) = inst.browser_ws_url {
                        spawn_browser_download_watcher(
                            bws.clone(),
                            dl_dir.clone(),
                            self.downloads.clone(),
                            self.windows.clone(),
                        );
                    }
                    info!("Browservice active on local CDP 127.0.0.1:{cdp_port} using {label}");
                    *guard = Some(inst);
                    if let Ok(mut t) = self.last_activity.lock() { *t = Instant::now(); }
                    return Ok((cdp_port, ctrl, dl_dir));
                }
                Err(e) => {
                    warn!(
                        "Browservice candidate {} ({}) failed: {e:#} -- trying next available browser if any",
                        backend.display_name,
                        backend.executable.display()
                    );
                    errors.push(format!("{}: {e}", backend.display_name));
                }
            }
        }

        Err(anyhow!(
            "All discovered browser candidates failed to start:\n - {}",
            errors.join("\n - ")
        ))
    }

    async fn reserve_webview_sentinel(&self, cdp_port: u16) -> Result<()> {
        let url = format!("http://127.0.0.1:{cdp_port}/json/list");
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Ok(Ok(response)) = tokio::time::timeout(Duration::from_secs(1), self.http_client.get(&url).send()).await {
                if let Ok(targets) = response.json::<Vec<CdpTargetInfo>>().await {
                    if let Some(target) = targets.iter().find(|t| t.target_type == "page" && t.url == "about:blank") {
                        self.claimed_targets.lock().await.insert(target.id.clone());
                        return Ok(());
                    }
                }
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        Err(anyhow!("WebView2 initial blank controller did not appear"))
    }

    async fn create_offscreen_target(
        &self,
        cdp_port: u16,
        wv2_ctrl_port: Option<u16>,
    ) -> Result<(String, String)> {
        let list_url = format!("http://127.0.0.1:{cdp_port}/json/list");

        if let Some(ctrl_port) = wv2_ctrl_port {
            if let Ok(resp) = self.http_client.get(&list_url).send().await {
                if let Ok(targets) = resp.json::<Vec<CdpTargetInfo>>().await {
                    let mut claimed = self.claimed_targets.lock().await;
                    for t in targets {
                        if t.target_type == "page"
                            && t.url == "about:blank"
                            && !claimed.contains(&t.id)
                        {
                            if let Some(ws) = t.ws_url {
                                claimed.insert(t.id.clone());
                                return Ok((t.id, ws));
                            }
                        }
                    }
                }
            }

            let marker = format!(
                "about:blank#__bv_slot_{}",
                SLOT_SEQ.fetch_add(1, Ordering::Relaxed)
            );
            let mut ctrl_stream = TcpStream::connect(("127.0.0.1", ctrl_port))
                .await
                .context("connect to WebView2 off-screen control port")?;
            let _ = ctrl_stream.set_nodelay(true);
            ctrl_stream
                .write_all(format!("NEW\t{marker}\n").as_bytes())
                .await?;
            let mut reader = BufReader::new(ctrl_stream);
            let mut reply = String::new();
            let _ =
                tokio::time::timeout(Duration::from_secs(10), reader.read_line(&mut reply)).await;

            let deadline = Instant::now() + Duration::from_secs(5);
            while Instant::now() < deadline {
                if let Ok(resp) = self.http_client.get(&list_url).send().await {
                    if let Ok(targets) = resp.json::<Vec<CdpTargetInfo>>().await {
                        let mut claimed = self.claimed_targets.lock().await;
                        if let Some(t) = targets.iter().find(|t| {
                            t.target_type == "page"
                                && t.url.contains(&marker)
                                && !claimed.contains(&t.id)
                        }) {
                            let ws = t.ws_url.clone().unwrap_or_else(|| {
                                format!("ws://127.0.0.1:{cdp_port}/devtools/page/{}", t.id)
                            });
                            claimed.insert(t.id.clone());
                            return Ok((t.id.clone(), ws));
                        }
                        if let Some(t) = targets
                            .iter()
                            .find(|t| t.target_type == "page" && !claimed.contains(&t.id))
                        {
                            let ws = t.ws_url.clone().unwrap_or_else(|| {
                                format!("ws://127.0.0.1:{cdp_port}/devtools/page/{}", t.id)
                            });
                            claimed.insert(t.id.clone());
                            return Ok((t.id.clone(), ws));
                        }
                    }
                }
                tokio::time::sleep(Duration::from_millis(35)).await;
            }
            return Err(anyhow!("Timed out waiting for off-screen WebView2 target"));
        }

        if let Ok(resp) = self.http_client.get(&list_url).send().await {
            if let Ok(targets) = resp.json::<Vec<CdpTargetInfo>>().await {
                let mut claimed = self.claimed_targets.lock().await;
                for t in targets {
                    if t.target_type == "page" && t.url == "about:blank" && !claimed.contains(&t.id)
                    {
                        if let Some(ws) = t.ws_url {
                            claimed.insert(t.id.clone());
                            return Ok((t.id, ws));
                        }
                    }
                }
            }
        }

        let new_endpoint = format!("http://127.0.0.1:{cdp_port}/json/new?about:blank");
        let created: CdpTargetInfo = match self.http_client.put(&new_endpoint).send().await {
            Ok(r) if r.status().is_success() => r.json().await?,
            _ => {
                self.http_client
                    .get(&new_endpoint)
                    .send()
                    .await?
                    .json()
                    .await?
            }
        };
        let ws = created
            .ws_url
            .unwrap_or_else(|| format!("ws://127.0.0.1:{cdp_port}/devtools/page/{}", created.id));
        self.claimed_targets.lock().await.insert(created.id.clone());
        Ok((created.id, ws))
    }

    async fn ensure_window_tab(
        &self,
        wid: &str,
        expected_url: &str,
        init_w: u32,
        init_h: u32,
    ) -> Result<Arc<TabHandle>> {
        self.start_reaper();
        let _gate = self.lifecycle_gate.lock().await;
        let (cdp_port, wv2_ctrl_port, dl_dir) = self.ensure_running_cdp().await?;

        {
            let mut wins = self.windows.lock().await;

            if wins.get(wid).is_some_and(|h| !h.is_alive()) { wins.remove(wid); }
            if let Some(existing) = wins.get(wid).cloned() {
                existing.mark_client_connected();
                let (cur_url, last_req_url, _) = existing.snapshot_meta();
                if !expected_url.is_empty() && expected_url != "about:blank" {
                    if urls_equivalent(expected_url, &cur_url) {
                        existing.set_last_requested_url(expected_url);
                    } else if !urls_equivalent(expected_url, &last_req_url)
                        && !last_req_url.is_empty()
                    {
                        existing.set_last_requested_url(expected_url);
                        let _ = existing.cmd_tx.send(WorkerCmd::Navigate {
                            url: expected_url.to_string(),
                        });
                    }
                }
                return Ok(existing);
            }

            // Do not evict another client's active transfer to make room.
            if wins.len() >= 16 { return Err(anyhow!("All Browservice tab slots are in use")); }

        }

        let (target_id, ws_url) = self
            .create_offscreen_target(cdp_port, wv2_ctrl_port)
            .await?;
        let handle = spawn_tab_worker_boxed(
            wid.to_string(),
            None,
            true,
            target_id,
            cdp_port,
            ws_url,
            Some(expected_url.to_string()),
            init_w.clamp(1, 3840),
            init_h.clamp(1, 2160),
            dl_dir,
            self.windows.clone(),
            self.claimed_targets.clone(),
            self.downloads.clone(),
        )
        .await?;

        self.windows
            .lock()
            .await
            .insert(wid.to_string(), handle.clone());
        Ok(handle)
    }

    pub async fn handle_proxy_request(
        &self,
        host: &str,
        virtual_port: u16,
        path_and_query: &str,
        req: &ParsedRequest,
        _peer_addr: &str,
        link_mode: LinkMode,
        routed_ppp: bool,
    ) -> HttpResponse {
        let url_prefix = match link_mode {
            LinkMode::ForwardProxy => "",
            LinkMode::WebPortal => "/_proxy/",
        };

        if !self.is_available() {
            return HttpResponse::retro_error(
                503,
                "Service Unavailable",
                "503 Service Unavailable",
                "Browservice mode (:88) requires Microsoft Edge WebView2, Edge, Chrome, or Chromium on the host machine.",
            );
        }

        if let Some(rest) = path_and_query.strip_prefix("/__bv__/") {
            if let Some(dl_rest) = rest.strip_prefix("dl/") {
                return self.handle_download_stream(dl_rest).await;
            }
            let (op, query) = match rest.split_once('?') {
                Some((o, q)) => (o, q),
                None => (rest, ""),
            };
            let params = parse_query_map(query);
            let mut response = match op {
                "frame.jpg" => self.handle_frame_jpg(&params, routed_ppp).await,
                "patch-list" if routed_ppp => self.handle_ppp_patch_list(&params).await,
                "patch.jpg" if routed_ppp => self.handle_ppp_patch_image(&params).await,
                "act" => self.handle_action(&params, virtual_port, url_prefix).await,
                "act-frame" => {
                    let response = self.handle_action(&params, virtual_port, url_prefix).await;
                    let seq = params.get("afseq").and_then(|s| s.parse::<u64>().ok()).unwrap_or(0);
                    win311_action_frame_response(response, seq)
                },
                "ismap" => {
                    self.handle_ismap_click(&params, query, virtual_port, url_prefix)
                        .await
                }
                _ => HttpResponse::retro_error(
                    404,
                    "Not Found",
                    "404 Not Found",
                    "Unknown Browservice endpoint.",
                ),
            };
            // The plain HTML ISMAP/image fallback has no wid parameter. Use the
            // same deterministic id as ensure_window_tab so its slow images
            // and downstream PPP ACKs also count as client activity.
            let response_wid = if op == "ismap" { None } else {
                params.get("wid").filter(|s| !s.is_empty()).cloned()
            }.or_else(|| params.get("u").map(|u| format!("noscript_{}", short_hash(u))));
            if let Some(wid) = response_wid {
                let wins = self.windows.lock().await;
                if let Some(tab) = wins.get(&wid) {
                    tab.mark_client_connected();
                    response.activity = Some(tab.last_used.clone());
                }
            }
            return response;
        }

        let (clean_path_and_query, popup_wid) = extract_bv_pop_param(path_and_query);
        let target_url = infer_real_target_url(host, &clean_path_and_query);

        self.render_interactive_shell(
            host,
            &clean_path_and_query,
            &target_url,
            popup_wid.as_deref(),
            virtual_port,
            url_prefix,
            needs_win98_jscript_client(req.header("user-agent")),
            needs_win311_jscript_client(req.header("user-agent")),
            req.header("user-agent").map(|ua| {
                let ua=ua.to_ascii_lowercase();
                let ie=ua.split_once("msie ").and_then(|(_,v)|v.split('.').next()).and_then(|v|v.parse::<u32>().ok());
                ie.is_some_and(|v|v>=5) || (ua.contains("trident/") && ua.contains("rv:11"))
            }).unwrap_or(false),
            routed_ppp,
        )
        .await
    }

    async fn handle_download_stream(&self, dl_rest: &str) -> HttpResponse {
        let clean_path = dl_rest.split('?').next().unwrap_or(dl_rest);
        let (guid_raw, name_raw) = match clean_path.split_once('/') {
            Some((g, n)) => (g, n),
            None => (clean_path, ""),
        };
        let guid = percent_decode(guid_raw);
        let record = {
            let map = self.downloads.lock().await;
            map.get(&guid).cloned()
        };
        let Some(rec) = record else {
            return HttpResponse::retro_error(
                404,
                "Not Found",
                "Download Expired or Not Found",
                "The requested Browservice download is no longer available in the gateway buffer.",
            );
        };
        let filename = if !name_raw.is_empty() {
            percent_decode(name_raw)
        } else {
            rec.filename.clone()
        };
        let mime = infer_download_mime(&filename);
        let mut response = HttpResponse::streaming_download(
            mime,
            &filename,
            StreamingDownload {
                file_path: rec.file_path.clone(),
                progress_rx: rec.progress_rx.clone(),
            },
            "browservice-download",
        );
        if let Ok(owner) = rec.owner.lock() {
            response.activity = owner.clone();
            if let Some(ref a) = response.activity { if let Ok(mut t) = a.lock() { *t = Instant::now(); } }
        }
        response
    }

    async fn render_interactive_shell(
        &self,
        requested_host: &str,
        clean_path_and_query: &str,
        target_url: &str,
        popup_wid: Option<&str>,
        virtual_port: u16,
        url_prefix: &str,
        win98_jscript: bool,
        win311_jscript: bool,
        ppp_ie: bool,
        routed_ppp: bool,
    ) -> HttpResponse {
        let mut page_title = requested_host.to_string();
        let mut effective_url = target_url.to_string();

        if let Some(pwid) = popup_wid {
            if let Some(tab) = self.windows.lock().await.get(pwid).cloned() {
                tab.mark_client_connected();
                let (cur_url, _, title) = tab.snapshot_meta();
                if !title.is_empty() {
                    page_title = title;
                }
                if !cur_url.is_empty() && cur_url != "about:blank" {
                    effective_url = cur_url.clone();
                    if let Some(redirect_loc) = compute_address_bar_redirect(
                        requested_host,
                        clean_path_and_query,
                        &cur_url,
                        virtual_port,
                        url_prefix,
                    ) {
                        let sep = if redirect_loc.contains('?') { '&' } else { '?' };
                        let loc_with_pop =
                            format!("{redirect_loc}{sep}__bv_pop={}", percent_encode(pwid));
                        return HttpResponse::redirect(loc_with_pop, "browservice-sync")
                            .with_header("Cache-Control", "no-store");
                    }
                }
            }
        }

        let html = if win311_jscript {
            render_browservice_win311_client_html(&effective_url, &page_title, popup_wid, virtual_port, url_prefix, routed_ppp)
        } else if routed_ppp && ppp_ie {
            render_browservice_old_ie_client_html(&effective_url, &page_title, popup_wid, virtual_port, url_prefix, false, true)
        } else if win98_jscript {
            render_browservice_win98_client_html(&effective_url, &page_title, popup_wid, virtual_port, url_prefix)
        } else {
            render_browservice_client_html(&effective_url, &page_title, popup_wid, virtual_port, url_prefix)
        };
        HttpResponse::ok("text/html; charset=utf-8", html.into_bytes(), "browservice")
            .with_header("Cache-Control", "no-store, no-cache, must-revalidate")
            .with_header("Pragma", "no-cache")
            .with_header("X-RetroWeb-Mode", "browservice")
    }

    async fn handle_frame_jpg(&self, params: &HashMap<String, String>, routed_ppp: bool) -> HttpResponse {
        let Some(u) = params.get("u") else {
            return HttpResponse::retro_error(
                400,
                "Bad Request",
                "400 Bad Request",
                "Missing target url `u`",
            );
        };
        let wid = params
            .get("wid")
            .filter(|s| !s.is_empty())
            .cloned()
            .unwrap_or_else(|| format!("noscript_{}", short_hash(u)));
        let (w, h) = viewport_dimensions(params);
        let poll = params.get("poll").map(|s| s == "1").unwrap_or(false);
        let stream_id = params
            .get("s")
            .cloned()
            .unwrap_or_else(|| "default".to_string());

        let tab = match self.ensure_window_tab(&wid, u, w, h).await {
            Ok(t) => t,
            Err(e) => {
                warn!("Browservice frame tab error for {u} (wid={wid}): {e:#}");
                return HttpResponse::retro_error(
                    502,
                    "Bad Gateway",
                    "502 Bad Gateway",
                    &format!("Browservice error: {e}"),
                );
            }
        };

        let _ = tab.cmd_tx.send(WorkerCmd::EnsureViewport { w, h });

        let prev_seq = tab
            .last_stream_seq
            .lock()
            .ok()
            .and_then(|m| m.get(&stream_id).copied())
            .unwrap_or(0);

        let matches_viewport = |snap: &FrameSnapshot| {
            snap.width == w && snap.height == h && jpeg_matches_viewport(&snap.jpeg, w, h)
        };
        let mut rx = tab.frame_rx.clone();

        {
            let snap = rx.borrow_and_update().clone();
            if snap.seq > 0 && matches_viewport(&snap) && (!poll || snap.seq > prev_seq)
            {
                if let Ok(mut m) = tab.last_stream_seq.lock() {
                    if m.len() > 32 {
                        m.clear();
                    }
                    m.insert(stream_id, snap.seq);
                }
                return ppp_initial_response(&tab, params, &snap.jpeg, routed_ppp);
            }
        }

        if !poll {
            let _ = tab.cmd_tx.send(WorkerCmd::RequestScreenshot);
            let deadline = tokio::time::Instant::now() + Duration::from_millis(3500);
            loop {
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                if remaining.is_zero() {
                    break;
                }
                match tokio::time::timeout(remaining, rx.changed()).await {
                    Ok(Ok(())) => {
                        let snap = rx.borrow_and_update().clone();
                        if snap.seq > 0 && matches_viewport(&snap) {
                            if let Ok(mut m) = tab.last_stream_seq.lock() {
                                m.insert(stream_id, snap.seq);
                            }
                            return ppp_initial_response(&tab, params, &snap.jpeg, routed_ppp);
                        }
                    }
                    _ => break,
                }
            }
            let snap = rx.borrow().clone();
            if !snap.jpeg.is_empty() && matches_viewport(&snap) {
                if let Ok(mut m) = tab.last_stream_seq.lock() {
                    m.insert(stream_id, snap.seq);
                }
                return ppp_initial_response(&tab, params, &snap.jpeg, routed_ppp);
            }
            return HttpResponse::no_content("browservice-idle");
        }

        let deadline = tokio::time::Instant::now() + Duration::from_millis(1400);
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return HttpResponse::no_content("browservice-idle");
            }
            match tokio::time::timeout(remaining, rx.changed()).await {
                Ok(Ok(())) => {
                    let snap = rx.borrow_and_update().clone();
                    if snap.seq > prev_seq && matches_viewport(&snap) {
                        if let Ok(mut m) = tab.last_stream_seq.lock() {
                            m.insert(stream_id, snap.seq);
                        }
                        return ppp_initial_response(&tab, params, &snap.jpeg, routed_ppp);
                    }
                }
                _ => return HttpResponse::no_content("browservice-idle"),
            }
        }
    }

    async fn handle_ppp_patch_list(&self, params: &HashMap<String, String>) -> HttpResponse {
        let token = params.get("token").and_then(|s|s.parse::<u64>().ok()).unwrap_or(0);
        let wid = params.get("wid").map(String::as_str).unwrap_or("");
        let stream = params.get("s").map(String::as_str).unwrap_or("");
        let ack = params.get("ack").and_then(|s|s.parse::<u64>().ok()).unwrap_or(0);
        let abort = params.get("abort").and_then(|s|s.parse::<u64>().ok()).unwrap_or(0);
        let mask = params.get("mask").and_then(|s|s.parse::<u32>().ok()).unwrap_or(0);
        let cover = match (params.get("cx"),params.get("cy"),params.get("cw"),params.get("ch")) {
            (Some(x),Some(y),Some(w),Some(h)) => x.parse::<u32>().ok().zip(y.parse::<u32>().ok()).zip(w.parse::<u32>().ok()).zip(h.parse::<u32>().ok()).map(|(((x,y),w),h)|(x,y,w,h)),
            _=>None,
        };
        let tab = { let wins=self.windows.lock().await; wins.get(wid).map(|t| { t.mark_client_connected(); t.clone() }) };
        let result = tab.and_then(|t| {
            let snap=t.frame_rx.borrow().clone();
            let mut streams=t.ppp_streams.lock().ok()?;
            streams.update(stream,ack,abort,mask,&snap.jpeg,cover)
        });
        let (id, records) = match result {
            Some((id, tiles)) => {
                let rows: Vec<_> = tiles.iter().enumerate().map(|(i, t)| {
                    (i, t.x, t.y, t.w, t.h, u8::from(t.full))
                }).collect();
                (id, serde_json::json!(rows))
            }
            None => (0, serde_json::Value::Null),
        };
        if params.get("json").map(String::as_str) == Some("1") {
            return HttpResponse::json(&(token, id, records))
                .with_header("Pragma", "no-cache");
        }
        ppp_list_response(token, id, &records.to_string())
    }
    async fn handle_ppp_patch_image(&self, params: &HashMap<String, String>) -> HttpResponse {
        let wid=params.get("wid").map(String::as_str).unwrap_or("");
        let stream=params.get("s").map(String::as_str).unwrap_or("");
        let batch=params.get("batch").and_then(|s|s.parse::<u64>().ok()).unwrap_or(0);
        let index=params.get("i").and_then(|s|s.parse::<usize>().ok()).unwrap_or(usize::MAX);
        let tab={ let wins=self.windows.lock().await; wins.get(wid).map(|t| { t.mark_client_connected(); t.clone() }) };
        let data=tab.and_then(|t|t.ppp_streams.lock().ok()?.tile(stream,batch,index));
        match data {Some(bytes)=>jpeg_response(&bytes),None=>HttpResponse::retro_error(404,"Not Found","Patch expired","The viewport patch is no longer available.")}
    }

    async fn handle_action(
        &self,
        params: &HashMap<String, String>,
        virtual_port: u16,
        url_prefix: &str,
    ) -> HttpResponse {
        let Some(u) = params.get("u") else {
            return HttpResponse::error_json(400, "Bad Request", "Missing `u`");
        };
        let wid = params
            .get("wid")
            .filter(|s| !s.is_empty())
            .cloned()
            .unwrap_or_else(|| format!("noscript_{}", short_hash(u)));
        let op = params.get("op").map(|s| s.as_str()).unwrap_or("poll");
        let (w, h) = viewport_dimensions(params);

        let tab = match self.ensure_window_tab(&wid, u, w, h).await {
            Ok(t) => t,
            Err(e) => {
                return HttpResponse::error_json(502, "Bad Gateway", e.to_string());
            }
        };

        let _ = tab.cmd_tx.send(WorkerCmd::EnsureViewport { w, h });

        let x = params
            .get("x")
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or(0.0)
            .round() as i32;
        let y = params
            .get("y")
            .and_then(|s| s.parse::<f64>().ok())
            .unwrap_or(0.0)
            .round() as i32;
        let btn_code = params
            .get("b")
            .and_then(|s| s.parse::<u32>().ok())
            .unwrap_or(0);
        let buttons = params
            .get("btns")
            .and_then(|s| s.parse::<i32>().ok())
            .unwrap_or(1);
        let click_count = params
            .get("cc")
            .and_then(|s| s.parse::<i32>().ok())
            .unwrap_or(1)
            .clamp(1, 3);
        let modifiers = params
            .get("m")
            .and_then(|s| s.parse::<i32>().ok())
            .unwrap_or(0);
        let button = mouse_button_name(btn_code);

        let popup_notified = tab.popup_notify.notified();
        let mut clip_out: Option<String> = None;

        match op {
            "mousedown" => {
                let _ = tab.cmd_tx.send(WorkerCmd::Mouse {
                    ev_type: "mousePressed",
                    x,
                    y,
                    button,
                    buttons: if buttons == 0 { 1 } else { buttons },
                    click_count,
                    delta_x: 0.0,
                    delta_y: 0.0,
                    modifiers,
                });
            }
            "mouseup" => {
                let _ = tab.cmd_tx.send(WorkerCmd::Mouse {
                    ev_type: "mouseReleased",
                    x,
                    y,
                    button,
                    buttons: 0,
                    click_count,
                    delta_x: 0.0,
                    delta_y: 0.0,
                    modifiers,
                });
                let _ = tokio::time::timeout(Duration::from_millis(65), popup_notified).await;
            }
            "click" => {
                let _ = tab.cmd_tx.send(WorkerCmd::Mouse {
                    ev_type: "mousePressed",
                    x,
                    y,
                    button,
                    buttons: 1,
                    click_count: 1,
                    delta_x: 0.0,
                    delta_y: 0.0,
                    modifiers,
                });
                let _ = tab.cmd_tx.send(WorkerCmd::Mouse {
                    ev_type: "mouseReleased",
                    x,
                    y,
                    button,
                    buttons: 0,
                    click_count: 1,
                    delta_x: 0.0,
                    delta_y: 0.0,
                    modifiers,
                });
                let _ = tokio::time::timeout(Duration::from_millis(65), popup_notified).await;
            }
            "move" => {
                let _ = tab.cmd_tx.send(WorkerCmd::Mouse {
                    ev_type: "mouseMoved",
                    x,
                    y,
                    // Chromium needs the active button on mouseMoved as well as in
                    // the buttons bitmask for text-selection drags.
                    button: mouse_move_button_name(buttons),
                    buttons,
                    click_count: 0,
                    delta_x: 0.0,
                    delta_y: 0.0,
                    modifiers,
                });
            }
            "wheel" => {
                let dx = params
                    .get("dx")
                    .and_then(|s| s.parse::<f64>().ok())
                    .unwrap_or(0.0);
                let dy = params
                    .get("dy")
                    .and_then(|s| s.parse::<f64>().ok())
                    .unwrap_or(120.0);
                let _ = tab.cmd_tx.send(WorkerCmd::Mouse {
                    ev_type: "mouseWheel",
                    x,
                    y,
                    button: "none",
                    buttons: 0,
                    click_count: 0,
                    delta_x: dx,
                    delta_y: dy,
                    modifiers,
                });
            }
            "keydown" | "keyup" => {
                let raw_key = params.get("k").cloned().unwrap_or_default();
                let vk_hint = params
                    .get("vk")
                    .and_then(|s| s.parse::<i32>().ok())
                    .unwrap_or(0);
                let (key, code, text, vk) = map_browser_key(&raw_key, vk_hint, modifiers);
                let ev_type = if op == "keydown" { "keyDown" } else { "keyUp" };
                let _ = tab.cmd_tx.send(WorkerCmd::Key {
                    ev_type,
                    key,
                    code,
                    text: if op == "keydown" { text } else { String::new() },
                    vk,
                    modifiers,
                });
                if op == "keydown" && raw_key == "Enter" {
                    let _ = tokio::time::timeout(Duration::from_millis(45), popup_notified).await;
                }
            }
            "char" => {
                if let Some(c_str) = params.get("c") {
                    for ch in c_str.chars() {
                        let _ = tab.cmd_tx.send(WorkerCmd::Char { ch, modifiers });
                    }
                }
            }
            "text" => {
                if let Some(txt) = params.get("t") {
                    if !txt.is_empty() {
                        let _ = tab.cmd_tx.send(WorkerCmd::InsertText { text: txt.clone() });
                    }
                }
            }
            "copy" | "cut" => {
                let (tx, rx) = oneshot::channel();
                if tab
                    .cmd_tx
                    .send(WorkerCmd::ClipboardOp {
                        cut: op == "cut",
                        reply: tx,
                    })
                    .is_ok()
                {
                    if let Ok(Ok(val)) = tokio::time::timeout(Duration::from_millis(350), rx).await
                    {
                        if !val.is_empty() {
                            clip_out = Some(val);
                        }
                    }
                }
            }
            "poll" | _ => {}
        }

        let (actual_url, _, title) = tab.snapshot_meta();
        let nav_redirect = if !actual_url.is_empty()
            && !urls_equivalent(u, &actual_url)
            && (actual_url.starts_with("http://") || actual_url.starts_with("https://"))
        {
            Some(to_browservice_proxy_url(
                &actual_url,
                virtual_port,
                url_prefix,
            ))
        } else {
            None
        };

        let opener_host = url::Url::parse(u)
            .ok()
            .and_then(|parsed| parsed.host_str().map(|s| s.to_string()))
            .unwrap_or_else(|| "example.com".to_string());
        let popups_raw = tab.drain_popups().await;
        let popups_json: Vec<serde_json::Value> = popups_raw
            .into_iter()
            .map(|p| {
                let base_proxy_url = if p.target_url.starts_with("http://")
                    || p.target_url.starts_with("https://")
                {
                    to_browservice_proxy_url(&p.target_url, virtual_port, url_prefix)
                } else {
                    format!("{url_prefix}http://{opener_host}:{virtual_port}/")
                };
                let sep = if base_proxy_url.contains('?') {
                    '&'
                } else {
                    '?'
                };
                let client_url =
                    format!("{base_proxy_url}{sep}__bv_pop={}", percent_encode(&p.wid));
                serde_json::json!({
                    "url": client_url,
                    "name": format!("__bv_wid_{}", p.wid),
                    "wid": p.wid,
                    "w": p.width,
                    "h": p.height,
                })
            })
            .collect();

        let downloads_raw = tab.drain_downloads().await;
        {
            let downloads = self.downloads.lock().await;
            for notice in &downloads_raw {
                if let Some(rec) = downloads.get(&notice.guid) {
                    if let Ok(mut owner) = rec.owner.lock() { *owner = Some(tab.last_used.clone()); }
                }
            }
        }
        let downloads_json: Vec<serde_json::Value> = downloads_raw
            .into_iter()
            .map(|d| {
                let clean_fn = sanitize_download_filename(&d.filename);
                let dl_url = format!(
                    "{url_prefix}http://{opener_host}:{virtual_port}/__bv__/dl/{}/{}",
                    percent_encode(&d.guid),
                    percent_encode(&clean_fn)
                );
                serde_json::json!({
                    "guid": d.guid,
                    "filename": clean_fn,
                    "url": dl_url,
                })
            })
            .collect();

        let payload = serde_json::json!({
            "ok": true,
            "actual_url": actual_url,
            "title": title,
            "nav": nav_redirect,
            "popups": popups_json,
            "downloads": downloads_json,
            "clip": clip_out,
        });

        HttpResponse::json(&payload)
    }

    async fn handle_ismap_click(
        &self,
        params: &HashMap<String, String>,
        raw_query: &str,
        virtual_port: u16,
        url_prefix: &str,
    ) -> HttpResponse {
        let Some(u) = params.get("u") else {
            return HttpResponse::retro_error(400, "Bad Request", "400 Bad Request", "Missing `u`");
        };
        let mut click_x = 0i32;
        let mut click_y = 0i32;
        if let Some(coord_part) = raw_query.rsplit(['?', '&']).next() {
            if let Some((xs, ys)) = coord_part.split_once(',') {
                click_x = xs.parse::<i32>().unwrap_or(0);
                click_y = ys.parse::<i32>().unwrap_or(0);
            }
        }
        let wid = format!("noscript_{}", short_hash(u));
        if let Ok(tab) = self.ensure_window_tab(&wid, u, 1024, 768).await {
            let _ = tab.cmd_tx.send(WorkerCmd::Mouse {
                ev_type: "mousePressed",
                x: click_x,
                y: click_y,
                button: "left",
                buttons: 1,
                click_count: 1,
                delta_x: 0.0,
                delta_y: 0.0,
                modifiers: 0,
            });
            let _ = tab.cmd_tx.send(WorkerCmd::Mouse {
                ev_type: "mouseReleased",
                x: click_x,
                y: click_y,
                button: "left",
                buttons: 0,
                click_count: 1,
                delta_x: 0.0,
                delta_y: 0.0,
                modifiers: 0,
            });
            tokio::time::sleep(Duration::from_millis(250)).await;
            let (actual, _, _) = tab.snapshot_meta();
            let dest = if actual.starts_with("http://") || actual.starts_with("https://") {
                to_browservice_proxy_url(&actual, virtual_port, url_prefix)
            } else {
                to_browservice_proxy_url(u, virtual_port, url_prefix)
            };
            return HttpResponse::redirect(dest, "browservice-ismap");
        }
        let dest = to_browservice_proxy_url(u, virtual_port, url_prefix);
        HttpResponse::redirect(dest, "browservice-ismap")
    }
}

// During startup CDP can report the requested viewport before the JPEG
// catches up. A wrong-size baseline disables delta updates for the session.
// Inspect only the header, leaving the full decode to Streams::reset.
fn viewport_dimensions(params: &HashMap<String, String>) -> (u32, u32) {
    let dimension = |key: &str, default: u32, max: u32| {
        params.get(key).and_then(|s| s.parse::<u32>().ok()).unwrap_or(default).clamp(1, max)
    };
    (dimension("w", 1024, 3840), dimension("h", 768, 2160))
}

fn jpeg_matches_viewport(jpeg: &[u8], w: u32, h: u32) -> bool {
    image::ImageReader::with_format(std::io::Cursor::new(jpeg), image::ImageFormat::Jpeg)
        .into_dimensions().ok() == Some((w, h))
}

fn ppp_initial_response(tab:&TabHandle, params:&HashMap<String,String>, jpeg:&[u8], routed_ppp:bool) -> HttpResponse {
    if routed_ppp && params.get("delta").map(String::as_str)==Some("1") {
        if let (Some(stream), Ok(mut streams))=(params.get("s"),tab.ppp_streams.lock()) { streams.reset(stream,jpeg); }
    }
    jpeg_response(jpeg)
}
fn ppp_list_response(token:u64,id:u64,records:&str)->HttpResponse {
    let body=format!("<!DOCTYPE html><html><body><script language=\"JavaScript\" type=\"text/javascript\">try {{ parent.bvPppManifest({token},{id},{records}); }} catch(e) {{}}</script></body></html>");
    HttpResponse::ok("text/html; charset=utf-8",body,"browservice-ppp-patches").with_header("Cache-Control","no-store, no-cache, must-revalidate").with_header("Pragma","no-cache")
}

fn jpeg_response(jpeg: &[u8]) -> HttpResponse {
    HttpResponse::ok("image/jpeg", jpeg.to_vec(), "browservice-frame")
        .with_header("Cache-Control", "no-store, no-cache, must-revalidate")
        .with_header("Pragma", "no-cache")
        .with_header("Expires", "0")
        .with_header("X-RetroWeb-Mode", "browservice-frame")
}

// ============================================================================
// Persistent CDP Tab Worker (Screencast + Locked Viewport + Popup Interception)
// ============================================================================

#[allow(clippy::too_many_arguments)]
fn spawn_tab_worker_boxed(
    wid: String,
    opener_wid: Option<String>,
    client_connected: bool,
    target_id: String,
    cdp_port: u16,
    ws_url: String,
    navigate_to: Option<String>,
    init_w: u32,
    init_h: u32,
    download_dir: PathBuf,
    all_windows: Arc<Mutex<HashMap<String, Arc<TabHandle>>>>,
    claimed_targets: Arc<Mutex<HashSet<String>>>,
    downloads: Arc<Mutex<HashMap<String, Arc<DownloadRecord>>>>,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Arc<TabHandle>>> + Send>> {
    Box::pin(spawn_tab_worker(
        wid,
        opener_wid,
        client_connected,
        target_id,
        cdp_port,
        ws_url,
        navigate_to,
        init_w,
        init_h,
        download_dir,
        all_windows,
        claimed_targets,
        downloads,
    ))
}

#[allow(clippy::too_many_arguments)]
async fn spawn_tab_worker(
    wid: String,
    opener_wid: Option<String>,
    client_connected: bool,
    target_id: String,
    cdp_port: u16,
    ws_url: String,
    navigate_to: Option<String>,
    init_w: u32,
    init_h: u32,
    download_dir: PathBuf,
    all_windows: Arc<Mutex<HashMap<String, Arc<TabHandle>>>>,
    claimed_targets: Arc<Mutex<HashSet<String>>>,
    downloads: Arc<Mutex<HashMap<String, Arc<DownloadRecord>>>>,
) -> Result<Arc<TabHandle>> {
    let mut ws = CdpSocket::connect(&ws_url).await?;

    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<WorkerCmd>();
    let (frame_tx, frame_rx) = watch::channel(FrameSnapshot {
        seq: 0,
        jpeg: Arc::new(Vec::new()),
        width: init_w,
        height: init_h,
    });
    let initial_url = navigate_to.clone().unwrap_or_default();
    let meta = Arc::new(RwLock::new(TabMeta {
        current_url: initial_url.clone(),
        last_requested_url: initial_url,
        title: String::new(),
    }));
    let pending_popups = Arc::new(Mutex::new(VecDeque::new()));
    let popup_notify = Arc::new(Notify::new());

    let next_id = Arc::new(AtomicU64::new(1));
    let alloc_id = move || next_id.fetch_add(1, Ordering::Relaxed);

    ws.send_command(alloc_id(), "Page.enable", serde_json::json!({}))
        .await?;
    ws.send_command(alloc_id(), "Runtime.enable", serde_json::json!({}))
        .await?;
    let discover_cmd_id = alloc_id();
    ws.send_command(
        discover_cmd_id,
        "Target.setDiscoverTargets",
        serde_json::json!({ "discover": true }),
    )
    .await?;

    ws.send_command(
        alloc_id(),
        "Emulation.setDeviceMetricsOverride",
        serde_json::json!({
            "width": init_w,
            "height": init_h,
            "deviceScaleFactor": 1.0,
            "mobile": false,
            "screenWidth": init_w,
            "screenHeight": init_h
        }),
    )
    .await?;
    ws.send_command(
        alloc_id(),
        "Emulation.setVisibleSize",
        serde_json::json!({ "width": init_w, "height": init_h }),
    )
    .await?;

    if let Some(ref nav_url) = navigate_to {
        if !nav_url.is_empty() && nav_url != "about:blank" {
            ws.send_command(
                alloc_id(),
                "Page.navigate",
                serde_json::json!({ "url": nav_url }),
            )
            .await?;
        }
    }

    ws.send_command(
        alloc_id(),
        "Page.startScreencast",
        serde_json::json!({
            "format": "jpeg",
            "quality": 82,
            "maxWidth": init_w,
            "maxHeight": init_h,
            "everyNthFrame": 1
        }),
    )
    .await?;

    let first_shot_id = alloc_id();
    ws.send_command(
        first_shot_id,
        "Page.captureScreenshot",
        viewport_screenshot_params(),
    )
    .await?;

    let meta_bg = meta.clone();
    let popups_bg = pending_popups.clone();
    let downloads_bg = downloads.clone();
    let pending_downloads = Arc::new(Mutex::new(VecDeque::<DownloadNotice>::new()));
    let pending_downloads_bg = pending_downloads.clone();
    let notify_bg = popup_notify.clone();
    let self_target_id = target_id.clone();
    let opener_wid_bg = opener_wid.clone();
    let client_connected_flag = Arc::new(AtomicBool::new(client_connected));
    let client_connected_handle = client_connected_flag.clone();
    let dl_dir_bg = download_dir.clone();
    let parent_wid_for_popups = wid.clone();
    let download_dir_for_popups = download_dir.clone();
    let downloads_for_popups = downloads.clone();

    tokio::spawn(async move {
        let mut cur_w = init_w;
        let mut cur_h = init_h;
        let mut seq: u64 = 0;
        let mut seq_at_last_input: u64 = 0;
        let mut screenshot_ids: HashMap<u64, (u32, u32)> = HashMap::new();
        screenshot_ids.insert(first_shot_id, (init_w, init_h));
        let mut fallback_capture_at: Option<tokio::time::Instant> =
            Some(tokio::time::Instant::now() + Duration::from_millis(220));
        let mut eval_title_ids: HashSet<u64> = HashSet::new();
        let mut eval_loc_ids: HashSet<u64> = HashSet::new();
        let mut eval_clipboard_ids: HashMap<u64, oneshot::Sender<String>> = HashMap::new();
        let mut discover_initial_replay_done = false;
        let mut last_window_open_hint: Option<(String, Option<u32>, Option<u32>, Instant)> = None;

        if navigate_to.is_none() {
            let lid = alloc_id();
            eval_loc_ids.insert(lid);
            let _ = ws
                .send_command(
                    lid,
                    "Runtime.evaluate",
                    serde_json::json!({
                        "expression": "(location && location.href) ? location.href : ''",
                        "returnByValue": true
                    }),
                )
                .await;
        }

        loop {
            let sleep_fut = async {
                match fallback_capture_at {
                    Some(deadline) => tokio::time::sleep_until(deadline).await,
                    None => std::future::pending::<()>().await,
                }
            };

            tokio::select! {
                biased;

                maybe_cmd = cmd_rx.recv() => {
                    let Some(cmd) = maybe_cmd else { break; };
                    match cmd {
                        WorkerCmd::Close => {
                            let _ = ws.send_command(alloc_id(), "Page.close", serde_json::json!({})).await;
                            break;
                        }
                        WorkerCmd::EnsureViewport { w, h } => {
                            if w != cur_w || h != cur_h {
                                cur_w = w;
                                cur_h = h;
                                let _ = ws.send_command(alloc_id(), "Page.stopScreencast", serde_json::json!({})).await;
                                let _ = ws.send_command(
                                    alloc_id(),
                                    "Emulation.setDeviceMetricsOverride",
                                    serde_json::json!({
                                        "width": w,
                                        "height": h,
                                        "deviceScaleFactor": 1.0,
                                        "mobile": false,
                                        "screenWidth": w,
                                        "screenHeight": h
                                    }),
                                ).await;
                                let _ = ws.send_command(
                                    alloc_id(),
                                    "Emulation.setVisibleSize",
                                    serde_json::json!({ "width": w, "height": h }),
                                ).await;
                                let _ = ws.send_command(
                                    alloc_id(),
                                    "Page.startScreencast",
                                    serde_json::json!({
                                        "format": "jpeg",
                                        "quality": 82,
                                        "maxWidth": w,
                                        "maxHeight": h,
                                        "everyNthFrame": 1
                                    }),
                                ).await;
                                let sid = alloc_id();
                                screenshot_ids.insert(sid, (w, h));
                                let _ = ws.send_command(
                                    sid,
                                    "Page.captureScreenshot",
                                    viewport_screenshot_params(),
                                ).await;
                            }
                        }
                        WorkerCmd::Navigate { url } => {
                            if let Ok(mut m) = meta_bg.write() {
                                m.current_url = url.clone();
                                m.last_requested_url = url.clone();
                            }
                            if ws.send_command(alloc_id(), "Page.navigate", serde_json::json!({ "url": url })).await.is_err() {
                                break;
                            }
                            fallback_capture_at = Some(tokio::time::Instant::now() + Duration::from_millis(180));
                            seq_at_last_input = seq;
                        }
                        WorkerCmd::RequestScreenshot => {
                            if screenshot_ids.len() < 2 {
                                let sid = alloc_id();
                                screenshot_ids.insert(sid, (cur_w, cur_h));
                                let _ = ws.send_command(
                                    sid,
                                    "Page.captureScreenshot",
                                    viewport_screenshot_params(),
                                ).await;
                            }
                        }
                        WorkerCmd::Mouse {
                            ev_type, x, y, button, buttons, click_count, delta_x, delta_y, modifiers
                        } => {
                            if ev_type == "mousePressed" {
                                let hover_payload = serde_json::json!({
                                    "type": "mouseMoved",
                                    "x": x,
                                    "y": y,
                                    "button": "none",
                                    "buttons": 0,
                                    "clickCount": 0,
                                    "modifiers": modifiers,
                                });
                                let _ = ws.send_command(alloc_id(), "Input.dispatchMouseEvent", hover_payload).await;
                            }
                            let mut payload = serde_json::json!({
                                "type": ev_type,
                                "x": x,
                                "y": y,
                                "button": button,
                                "buttons": buttons,
                                "clickCount": click_count,
                                "modifiers": modifiers,
                            });
                            if ev_type == "mouseWheel" {
                                payload["deltaX"] = serde_json::json!(delta_x);
                                payload["deltaY"] = serde_json::json!(delta_y);
                            }
                            if ws.send_command(alloc_id(), "Input.dispatchMouseEvent", payload).await.is_err() {
                                break;
                            }
                            if ev_type != "mouseMoved" {
                                seq_at_last_input = seq;
                                fallback_capture_at = Some(tokio::time::Instant::now() + Duration::from_millis(65));
                            }
                        }
                        WorkerCmd::Key { ev_type, key, code, text, vk, modifiers } => {
                            let mut payload = serde_json::json!({
                                "type": ev_type,
                                "key": key,
                                "code": code,
                                "windowsVirtualKeyCode": vk,
                                "nativeVirtualKeyCode": vk,
                                "modifiers": modifiers,
                            });
                            if !text.is_empty() {
                                payload["text"] = serde_json::json!(text);
                                payload["unmodifiedText"] = serde_json::json!(text);
                            }
                            if ws.send_command(alloc_id(), "Input.dispatchKeyEvent", payload).await.is_err() {
                                break;
                            }
                            seq_at_last_input = seq;
                            fallback_capture_at = Some(tokio::time::Instant::now() + Duration::from_millis(65));
                        }
                        WorkerCmd::Char { ch, modifiers } => {
                            let text = ch.to_string();
                            let payload = serde_json::json!({
                                "type": "char",
                                "key": text,
                                "text": text,
                                "unmodifiedText": text,
                                "modifiers": modifiers,
                            });
                            if ws.send_command(alloc_id(), "Input.dispatchKeyEvent", payload).await.is_err() {
                                break;
                            }
                            seq_at_last_input = seq;
                            fallback_capture_at = Some(tokio::time::Instant::now() + Duration::from_millis(65));
                        }
                        WorkerCmd::ClipboardOp { cut, reply } => {
                            let expr = if cut {
                                "(function(){var e=document.activeElement,s='';if(e&&typeof e.selectionStart==='number')s=e.value.substring(e.selectionStart,e.selectionEnd);else if(window.getSelection)s=String(window.getSelection());try{document.execCommand('cut')}catch(x){}return s})()"
                            } else {
                                "(function(){var e=document.activeElement;if(e&&typeof e.selectionStart==='number')return e.value.substring(e.selectionStart,e.selectionEnd);return window.getSelection?String(window.getSelection()):''})()"
                            };
                            let id = alloc_id();
                            eval_clipboard_ids.insert(id, reply);
                            if ws.send_command(id, "Runtime.evaluate", serde_json::json!({
                                "expression": expr,
                                "returnByValue": true,
                                "userGesture": true
                            })).await.is_err() {
                                if let Some(tx) = eval_clipboard_ids.remove(&id) { let _ = tx.send(String::new()); }
                                break;
                            }
                            seq_at_last_input = seq;
                            fallback_capture_at = Some(tokio::time::Instant::now() + Duration::from_millis(65));
                        }
                        WorkerCmd::InsertText { text } => {
                            if ws.send_command(alloc_id(), "Input.insertText", serde_json::json!({ "text": text })).await.is_err() {
                                break;
                            }
                            seq_at_last_input = seq;
                            fallback_capture_at = Some(tokio::time::Instant::now() + Duration::from_millis(65));
                        }
                    }
                }

                _ = sleep_fut => {
                    fallback_capture_at = None;
                    if seq == seq_at_last_input && screenshot_ids.is_empty() {
                        let sid = alloc_id();
                        screenshot_ids.insert(sid, (cur_w, cur_h));
                        let _ = ws.send_command(
                            sid,
                            "Page.captureScreenshot",
                            viewport_screenshot_params(),
                        ).await;
                    }
                }

                frame_res = ws.read_frame() => {
                    let Ok(frame_bytes) = frame_res else { break; };
                    if frame_bytes.is_empty() {
                        continue;
                    }
                    let Ok(msg) = serde_json::from_slice::<serde_json::Value>(&frame_bytes) else {
                        continue;
                    };

                    if let Some(method) = msg.get("method").and_then(|v| v.as_str()) {
                        match method {
                            "Page.screencastFrame" => {
                                if let Some(sess_id) = msg.pointer("/params/sessionId").and_then(|v| v.as_i64()) {
                                    let _ = ws.send_command(
                                        alloc_id(),
                                        "Page.screencastFrameAck",
                                        serde_json::json!({ "sessionId": sess_id }),
                                    ).await;
                                }
                                let meta_w = msg
                                    .pointer("/params/metadata/deviceWidth")
                                    .and_then(|v| v.as_u64())
                                    .map(|v| v as u32)
                                    .unwrap_or(cur_w);
                                let meta_h = msg
                                    .pointer("/params/metadata/deviceHeight")
                                    .and_then(|v| v.as_u64())
                                    .map(|v| v as u32)
                                    .unwrap_or(cur_h);
                                if meta_w == cur_w && meta_h == cur_h {
                                    if let Some(b64) = msg.pointer("/params/data").and_then(|v| v.as_str()) {
                                        if let Ok(jpeg) = base64::engine::general_purpose::STANDARD.decode(b64) {
                                            if !jpeg.is_empty() {
                                                seq += 1;
                                                let _ = frame_tx.send(FrameSnapshot {
                                                    seq,
                                                    jpeg: Arc::new(jpeg),
                                                    width: cur_w,
                                                    height: cur_h,
                                                });
                                            }
                                        }
                                    }
                                }
                            }
                            "Page.windowOpen" => {
                                let pop_url = msg.pointer("/params/url").and_then(|v| v.as_str()).unwrap_or("").to_string();
                                let mut pw: Option<u32> = None;
                                let mut ph: Option<u32> = None;
                                if let Some(feats) = msg.pointer("/params/windowFeatures").and_then(|v| v.as_array()) {
                                    for f in feats {
                                        if let Some(s) = f.as_str() {
                                            if let Some(val) = s.strip_prefix("width=") {
                                                pw = val.parse::<u32>().ok().map(|v| v.clamp(1, 3840));
                                            } else if let Some(val) = s.strip_prefix("height=") {
                                                ph = val.parse::<u32>().ok().map(|v| v.clamp(1, 2160));
                                            }
                                        }
                                    }
                                }
                                last_window_open_hint = Some((pop_url, pw, ph, Instant::now()));
                            }
                            "Target.targetCreated" => {
                                let t_type = msg.pointer("/params/targetInfo/type").and_then(|v| v.as_str()).unwrap_or("");
                                let opener = msg.pointer("/params/targetInfo/openerId").and_then(|v| v.as_str()).unwrap_or("");
                                let child_tid = msg.pointer("/params/targetInfo/targetId").and_then(|v| v.as_str()).unwrap_or("").to_string();
                                let info_url = msg.pointer("/params/targetInfo/url").and_then(|v| v.as_str()).unwrap_or("").to_string();

                                let has_recent_window_open_hint = last_window_open_hint
                                    .as_ref()
                                    .map(|(_, _, _, ts)| ts.elapsed() < Duration::from_secs(3))
                                    .unwrap_or(false);
                                if discover_initial_replay_done
                                    && !child_tid.is_empty()
                                    && is_popup_target_candidate(
                                        t_type,
                                        opener,
                                        &self_target_id,
                                        has_recent_window_open_hint,
                                    )
                                {
                                    let newly_claimed = claimed_targets.lock().await.insert(child_tid.clone());
                                    if newly_claimed {
                                        let (hint_url, pw, ph) = match last_window_open_hint.take() {
                                            Some((u, w, h, ts)) if ts.elapsed() < Duration::from_secs(3) => (u, w, h),
                                            _ => (String::new(), None, None),
                                        };
                                        let effective_pop_url = if !info_url.is_empty() && info_url != "about:blank" {
                                            info_url
                                        } else {
                                            hint_url
                                        };
                                        let popup_wid = format!("pop_{}", POPUP_SEQ.fetch_add(1, Ordering::Relaxed));
                                        let child_ws_url = format!("ws://127.0.0.1:{cdp_port}/devtools/page/{child_tid}");
                                        let init_pw = pw.unwrap_or(1024);
                                        let init_ph = ph.unwrap_or(768);

                                        let wins_clone = all_windows.clone();
                                        let claimed_clone = claimed_targets.clone();
                                        let popups_q = popups_bg.clone();
                                        let notify_q = notify_bg.clone();
                                        let popup_parent_wid = parent_wid_for_popups.clone();
                                        let popup_parent_target = self_target_id.clone();
                                        let popup_download_dir = download_dir_for_popups.clone();
                                        let popup_downloads = downloads_for_popups.clone();

                                        tokio::spawn(async move {
                                            let popup_parent_wid_for_check = popup_parent_wid.clone();
                                            match spawn_tab_worker_boxed(
                                                popup_wid.clone(),
                                                Some(popup_parent_wid),
                                                false,
                                                child_tid.clone(),
                                                cdp_port,
                                                child_ws_url,
                                                None,
                                                init_pw,
                                                init_ph,
                                                popup_download_dir,
                                                wins_clone.clone(),
                                                claimed_clone,
                                                popup_downloads,
                                            ).await {
                                                Ok(child_handle) => {
                                                    if effective_pop_url.starts_with("http://") || effective_pop_url.starts_with("https://") {
                                                        if let Ok(mut m) = child_handle.meta.write() {
                                                            if m.current_url.is_empty() || m.current_url == "about:blank" {
                                                                m.current_url = effective_pop_url.clone();
                                                            }
                                                            m.last_requested_url = effective_pop_url.clone();
                                                        }
                                                    }
                                                    let mut wins = wins_clone.lock().await;
                                                    if !wins.get(&popup_parent_wid_for_check).is_some_and(|parent| parent.target_id == popup_parent_target) {
                                                        let _ = child_handle.cmd_tx.send(WorkerCmd::Close);
                                                        return;
                                                    }
                                                    wins.insert(popup_wid.clone(), child_handle);
                                                    drop(wins);
                                                    popups_q.lock().await.push_back(PopupDescriptor {
                                                        wid: popup_wid,
                                                        target_url: effective_pop_url,
                                                        width: pw,
                                                        height: ph,
                                                    });
                                                    notify_q.notify_waiters();
                                                }
                                                Err(e) => {
                                                    warn!("Failed to attach popup TabWorker {child_tid}: {e:#}");
                                                }
                                            }
                                        });
                                    }
                                }
                            }
                            "Page.downloadWillBegin" => {
                                let guid = msg.pointer("/params/guid").and_then(|v| v.as_str()).unwrap_or("").to_string();
                                let filename = msg.pointer("/params/suggestedFilename").and_then(|v| v.as_str()).unwrap_or("download").to_string();
                                if !guid.is_empty() {
                                    let rec = get_or_create_download(&downloads_bg, &dl_dir_bg, &guid, &filename).await;
                                    if !rec.notified.swap(true, Ordering::Relaxed) {
                                        let notice = DownloadNotice { guid, filename: rec.filename.clone() };
                                        let target = if client_connected_flag.load(Ordering::Relaxed) {
                                            Some(pending_downloads_bg.clone())
                                        } else if let Some(parent_wid) = opener_wid_bg.as_ref() {
                                            all_windows.lock().await.get(parent_wid).map(|h| h.pending_downloads.clone())
                                        } else {
                                            None
                                        };
                                        if let Some(q) = target { q.lock().await.push_back(notice); }
                                    }
                                }
                            }
                            "Page.frameNavigated" => {
                                let is_top = msg.pointer("/params/frame/parentId").map(|v| v.is_null()).unwrap_or(true);
                                if is_top {
                                    if let Some(u) = msg.pointer("/params/frame/url").and_then(|v| v.as_str()) {
                                        if !u.is_empty() && !u.starts_with("chrome-error://") && !u.contains("#__bv_slot_") {
                                            if let Ok(mut m) = meta_bg.write() {
                                                m.current_url = u.to_string();
                                            }
                                        }
                                    }
                                }
                            }
                            "Page.navigatedWithinDocument" => {
                                if let Some(u) = msg.pointer("/params/url").and_then(|v| v.as_str()) {
                                    if !u.is_empty() && !u.contains("#__bv_slot_") {
                                        if let Ok(mut m) = meta_bg.write() {
                                            m.current_url = u.to_string();
                                        }
                                    }
                                }
                            }
                            "Page.loadEventFired" | "Page.domContentEventFired" => {
                                let tid = alloc_id();
                                eval_title_ids.insert(tid);
                                let _ = ws.send_command(
                                    tid,
                                    "Runtime.evaluate",
                                    serde_json::json!({
                                        "expression": "document.title || ''",
                                        "returnByValue": true
                                    }),
                                ).await;
                                if screenshot_ids.is_empty() {
                                    let sid = alloc_id();
                                    screenshot_ids.insert(sid, (cur_w, cur_h));
                                    let _ = ws.send_command(
                                        sid,
                                        "Page.captureScreenshot",
                                        viewport_screenshot_params(),
                                    ).await;
                                }
                            }
                            _ => {}
                        }
                        continue;
                    }

                    if let Some(resp_id) = msg.get("id").and_then(|v| v.as_u64()) {
                        if resp_id == discover_cmd_id {
                            discover_initial_replay_done = true;
                        } else if let Some((shot_w, shot_h)) = screenshot_ids.remove(&resp_id) {
                            if shot_w == cur_w && shot_h == cur_h {
                                if let Some(b64) = msg.pointer("/result/data").and_then(|v| v.as_str()) {
                                    if let Ok(jpeg) = base64::engine::general_purpose::STANDARD.decode(b64) {
                                        if !jpeg.is_empty() {
                                            seq += 1;
                                            let _ = frame_tx.send(FrameSnapshot {
                                                seq,
                                                jpeg: Arc::new(jpeg),
                                                width: cur_w,
                                                height: cur_h,
                                            });
                                        }
                                    }
                                }
                            }
                        } else if eval_title_ids.remove(&resp_id) {
                            if let Some(t) = msg.pointer("/result/result/value").and_then(|v| v.as_str()) {
                                if !t.is_empty() {
                                    if let Ok(mut m) = meta_bg.write() {
                                        m.title = t.to_string();
                                    }
                                }
                            }
                        } else if eval_loc_ids.remove(&resp_id) {
                            if let Some(u) = msg.pointer("/result/result/value").and_then(|v| v.as_str()) {
                                if (u.starts_with("http://") || u.starts_with("https://")) && !u.contains("#__bv_slot_") {
                                    if let Ok(mut m) = meta_bg.write() {
                                        if m.current_url.is_empty() || m.current_url == "about:blank" {
                                            m.current_url = u.to_string();
                                        }
                                        if m.last_requested_url.is_empty() {
                                            m.last_requested_url = u.to_string();
                                        }
                                    }
                                }
                            }
                        } else if let Some(reply) = eval_clipboard_ids.remove(&resp_id) {
                            let text = msg.pointer("/result/result/value").and_then(|v| v.as_str()).unwrap_or("").to_string();
                            let _ = reply.send(text);
                        }
                    }
                }
            }
        }
        debug!("Browservice TabWorker exited for wid={wid}");
    });

    Ok(Arc::new(TabHandle {
        target_id,
        opener_wid,
        client_connected: client_connected_handle,
        cmd_tx,
        frame_rx,
        meta,
        pending_popups,
        pending_downloads,
        popup_notify,
        last_used: Arc::new(std::sync::Mutex::new(Instant::now())),
        last_stream_seq: std::sync::Mutex::new(HashMap::new()),
        ppp_streams: std::sync::Mutex::new(Default::default()),
    }))
}

// ============================================================================
// Headless Browser Process Spawning (Windows WebView2 COM v7 + Chromium CLI)
// ============================================================================

const ADBLOCK_README: &str = r#"Browservice optional ad blocking
================================

To enable ad blocking, extract a trusted, unpacked Chromium-compatible ad
blocker directly into this folder. The extension's manifest.json must be here
(next to this README), along with all its scripts, rules and other files.

Example:
    adblock/README.txt
    adblock/manifest.json
    adblock/rules/
    adblock/...

Use a Manifest V3 extension such as uBlock Origin Lite, with default settings
that work without a toolbar or interactive setup. Manifest V2 only works on
runtimes that still support it. Do not copy a ZIP, CRX file or extension ID
here instead of the extracted files.

Restart RetroWeb after installing, updating or removing the extension.
An empty folder (or just this README) disables ad blocking. Only Browservice
pages are affected, and browser profiles/settings reset on idle restarts.
On Windows use a current Edge WebView2 Runtime; on Linux/macOS use Chromium
or Chrome for Testing, since recent branded Chrome/Edge desktop versions
restrict command-line extension loading.

RetroWeb does not download extensions. Only use extensions you trust.
"#;

fn seed_adblock_readme(dir: &Path) -> Result<()> {
    use std::io::Write;
    std::fs::create_dir_all(dir)?;
    // Never overwrite an existing operator README.
    match std::fs::OpenOptions::new().write(true).create_new(true).open(dir.join("README.txt")) {
        Ok(mut file) => file.write_all(ADBLOCK_README.as_bytes())?,
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.into()),
    }
    Ok(())
}

/// Only an explicitly provided unpacked extension is loaded. A missing or
/// README-only directory leaves the original browser startup path unchanged.
fn find_adblock_extension(dir: &Path) -> Result<Option<PathBuf>> {
    let mut entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e).with_context(|| format!("read {}", dir.display())),
    };
    let mut has_extension_files = false;
    for entry in &mut entries {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !name.eq_ignore_ascii_case("README.txt") && !name.eq_ignore_ascii_case("README.md") {
            has_extension_files = true;
            break;
        }
    }
    if !has_extension_files {
        return Ok(None);
    }
    let manifest = dir.join("manifest.json");
    let bytes = std::fs::read(&manifest).with_context(|| {
        format!("Unpack the Browservice adblock extension directly into {} (manifest.json required)", dir.display())
    })?;
    let parsed: serde_json::Value = serde_json::from_slice(&bytes)
        .with_context(|| format!("invalid extension manifest {}", manifest.display()))?;
    if !matches!(parsed.get("manifest_version").and_then(|v| v.as_u64()), Some(2 | 3)) {
        return Err(anyhow!("{} must declare manifest_version 2 or 3", manifest.display()));
    }
    Ok(Some(std::fs::canonicalize(dir)?))
}

async fn spawn_candidate_browser(
    backend: &BrowserBackendInfo,
    profile_dir: &Path,
    adblock: Option<&Path>,
    cdp_port: u16,
    http_client: &reqwest::Client,
) -> Result<HeadlessInstance> {
    match backend.kind {
        BrowserBackendKind::EdgeWebView2Com => {
            let ver_dir = backend
                .executable
                .parent()
                .ok_or_else(|| anyhow!("Invalid WebView2 directory"))?;
            let (dll_path, platform_flag) = find_ebwebview_dll(ver_dir).ok_or_else(|| {
                anyhow!(
                    "EmbeddedBrowserWebView.dll not found under {}",
                    ver_dir.display()
                )
            })?;
            let csc_path =
                find_dotnet_csc().ok_or_else(|| anyhow!(".NET Framework csc.exe not found"))?;
            spawn_webview2_com_host(
                backend,
                &dll_path,
                &csc_path,
                platform_flag,
                profile_dir,
                adblock,
                cdp_port,
                http_client,
            )
            .await
        }
        BrowserBackendKind::ChromiumCli => {
            spawn_chromium_cli_browser(backend, profile_dir, adblock, cdp_port, http_client).await
        }
    }
}

fn prepare_isolated_profile_dir(profile_dir: &Path, prefix: &str) -> Result<PathBuf> {
    if let Ok(rd) = std::fs::read_dir(profile_dir) {
        for entry in rd.flatten() {
            let p = entry.path();
            if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                if name.starts_with(prefix) {
                    let _ = std::fs::remove_dir_all(&p);
                }
            }
        }
    }
    static RUN_COUNTER: AtomicU64 = AtomicU64::new(1);
    let n = RUN_COUNTER.fetch_add(1, Ordering::Relaxed);
    let dir = profile_dir.join(format!("{prefix}_{}_{}", std::process::id(), n));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

async fn spawn_webview2_com_host(
    backend: &BrowserBackendInfo,
    dll_path: &Path,
    csc_path: &Path,
    platform_flag: &str,
    profile_dir: &Path,
    adblock: Option<&Path>,
    cdp_port: u16,
    http_client: &reqwest::Client,
) -> Result<HeadlessInstance> {
    let host_dir = profile_dir.join("wv2_host");
    let wv2_data_dir = prepare_isolated_profile_dir(profile_dir, "wv2_run")?;
    std::fs::create_dir_all(&host_dir)?;

    let host_exe = host_dir.join(format!(
        "retroweb-wv2-host-{WV2_HOST_VERSION}-{platform_flag}.exe"
    ));
    let host_cs = host_dir.join(format!("retroweb-wv2-host-{WV2_HOST_VERSION}.cs"));

    if !host_exe.exists() {
        std::fs::write(&host_cs, WV2_HOST_CS)
            .with_context(|| format!("write {}", host_cs.display()))?;
        let win_out = to_native_os_path(&host_exe);
        let win_cs = to_native_os_path(&host_cs);
        let csc_bin = csc_path.to_path_buf();
        let pflag = platform_flag.to_string();
        info!("Compiling native WebView2 COM host ({WV2_HOST_VERSION}): {win_out}");

        let output = tokio::task::spawn_blocking(move || {
            Command::new(csc_bin)
                .args([
                    "/nologo",
                    "/target:winexe",
                    "/optimize+",
                    &format!("/platform:{pflag}"),
                    &format!("/out:{win_out}"),
                    "/r:System.dll",
                    "/r:System.Drawing.dll",
                    "/r:System.Windows.Forms.dll",
                    &win_cs,
                ])
                .output()
        })
        .await
        .context("join csc.exe task")?
        .context("invoke csc.exe for WebView2 host")?;

        if !output.status.success() || !host_exe.exists() {
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(anyhow!(
                "csc.exe failed ({}): {} {}",
                output.status,
                stdout.trim(),
                stderr.trim()
            ));
        }
    }

    let ctrl_port = allocate_ephemeral_loopback_port()?;
    let win_dll = to_native_os_path(dll_path);
    let win_data = to_native_os_path(&wv2_data_dir);

    info!(
        "Starting Browservice WebView2 COM host ({WV2_HOST_VERSION}): {} on CDP 127.0.0.1:{cdp_port} (ctrl 127.0.0.1:{ctrl_port})",
        host_exe.display()
    );

    // APE's POSIX PID is not necessarily the native Windows PID. Also pass
    // process creation time so even reuse before OpenProcess fails closed.
    let (native_pid, native_creation) = crate::win_parent::current_process_identity()
        .context("obtain native Windows parent identity for WebView host")?;
    let mut command = Command::new(&host_exe);
    command.args([
        &win_dll,
        &win_data,
        &cdp_port.to_string(),
        &ctrl_port.to_string(),
        &native_pid.to_string(),
        &native_creation.to_string(),
    ]);
    if let Some(path) = adblock {
        command.arg(to_native_os_path(path));
    }
    let child = command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("spawn WebView2 COM host {}", host_exe.display()))?;

    let mut instance = wait_for_cdp_ready(
        child,
        cdp_port,
        Some(ctrl_port),
        backend.clone(),
        http_client,
        wv2_data_dir,
    )
    .await?;
    if adblock.is_some() {
        let marker = instance.profile_dir.join("retroweb-adblock-ready");
        let log = instance.profile_dir.join("wv2-host.log");
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            if marker.is_file() {
                info!("Browservice adblock extension installed in Edge WebView2");
                break;
            }
            let failure = if let Some(status) = instance.child.try_wait()? {
                Some(format!("WebView2 exited ({status}) before installing the adblock extension"))
            } else if Instant::now() >= deadline {
                Some("WebView2 timed out installing the adblock extension".to_string())
            } else {
                None
            };
            if let Some(reason) = failure {
                // The profile (and host log) is removed on failed-instance drop.
                let details = std::fs::read_to_string(&log).unwrap_or_default();
                let last = details.lines().last().unwrap_or("");
                return Err(anyhow!("{reason}: {last}"));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    Ok(instance)
}

async fn spawn_chromium_cli_browser(
    backend: &BrowserBackendInfo,
    profile_dir: &Path,
    adblock: Option<&Path>,
    cdp_port: u16,
    http_client: &reqwest::Client,
) -> Result<HeadlessInstance> {
    let cdp_profile_dir = prepare_isolated_profile_dir(profile_dir, "cdp_run")?;
    let native_user_data_dir = to_native_os_path(&cdp_profile_dir);

    info!(
        "Starting Browservice headless runtime: {} ({}) on local CDP 127.0.0.1:{cdp_port} (profile: {})",
        backend.display_name,
        backend.executable.display(),
        native_user_data_dir
    );

    let mut args = vec![
        "--headless=new".to_string(),
        "--disable-gpu".to_string(),
        "--hide-scrollbars".to_string(),
        "--mute-audio".to_string(),
        "--no-first-run".to_string(),
        "--no-default-browser-check".to_string(),
        "--disable-popup-blocking".to_string(),
        "--force-device-scale-factor=1".to_string(),
        "--high-dpi-support=1".to_string(),
        "--disable-background-networking".to_string(),
        "--disable-background-timer-throttling".to_string(),
        "--disable-backgrounding-occluded-windows".to_string(),
        "--disable-renderer-backgrounding".to_string(),
        "--disable-sync".to_string(),
        "--window-size=2560,1600".to_string(),
        format!("--remote-debugging-port={cdp_port}"),
        "--remote-debugging-address=127.0.0.1".to_string(),
        "--remote-allow-origins=*".to_string(),
        format!("--user-data-dir={native_user_data_dir}"),
    ];

    if !is_windows_host() {
        args.push("--no-sandbox".to_string());
        args.push("--disable-dev-shm-usage".to_string());
    }
    if let Some(path) = adblock {
        let native_path = to_native_os_path(path);
        // Chromium parses this switch as a comma-separated path list.
        if native_path.contains(',') {
            return Err(anyhow!("Chromium adblock extension path cannot contain a comma: {native_path}"));
        }
        args.push(format!("--load-extension={native_path}"));
    }
    args.push("about:blank".to_string());

    let child = Command::new(&backend.executable)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("spawn headless browser {}", backend.executable.display()))?;

    let instance = wait_for_cdp_ready(
        child, cdp_port, None, backend.clone(), http_client, cdp_profile_dir,
    )
    .await?;
    if let Some(path) = adblock {
        verify_chromium_adblock(cdp_port, http_client, path).await?;
        info!("Browservice adblock extension enabled in {}", backend.display_name);
    }
    Ok(instance)
}

/// A browser may accept --load-extension but silently ignore it (notably
/// some branded Chrome/Edge releases). Inspect the internal extension manager
/// before serving any guest page; an enabled extension need not have a
/// background/service-worker CDP target. The temporary tab is never a guest tab.
async fn verify_chromium_adblock(cdp_port: u16, http_client: &reqwest::Client, path: &Path) -> Result<()> {
    let base = format!("http://127.0.0.1:{cdp_port}");
    let target: CdpTargetInfo = tokio::time::timeout(
        Duration::from_secs(2),
        async {
            Ok::<_, anyhow::Error>(http_client.put(format!("{base}/json/new?chrome://extensions/"))
                .send().await?.error_for_status()?.json().await?)
        },
    ).await.context("open Chromium extension manager")??;
    let expected = to_native_os_path(path);
    let verification = tokio::time::timeout(Duration::from_secs(6), async {
        let ws_url = target.ws_url.as_deref().ok_or_else(|| anyhow!("No extension manager CDP URL"))?;
        let mut ws = CdpSocket::connect(ws_url).await?;
        let mut id = 0u64;
        loop {
            id += 1;
            ws.send_command(id, "Runtime.evaluate", serde_json::json!({
                "expression": "typeof chrome !== 'undefined' && chrome.developerPrivate ? new Promise(resolve => chrome.developerPrivate.getExtensionsInfo({includeDisabled:true,includeTerminated:true}, xs => resolve(xs.map(e => ({path:e.path,state:e.state,location:e.location}))))) : null",
                "awaitPromise": true,
                "returnByValue": true
            })).await?;
            loop {
                let frame = ws.read_frame().await?;
                let Ok(msg) = serde_json::from_slice::<serde_json::Value>(&frame) else { continue; };
                if msg.get("id").and_then(|v| v.as_u64()) != Some(id) { continue; }
                if let Some(items) = msg.pointer("/result/result/value").and_then(|v| v.as_array()) {
                    if items.iter().any(|e| {
                        e.get("state").and_then(|v| v.as_str()) == Some("ENABLED")
                            && e.get("location").and_then(|v| v.as_str()) == Some("UNPACKED")
                            && e.get("path").and_then(|v| v.as_str()).is_some_and(|p| {
                                if is_windows_host() {
                                    // Canonicalize browser-native paths through the same
                                    // host conversion used for the launch switch.
                                    to_native_os_path(Path::new(&normalize_host_path(p)))
                                        .eq_ignore_ascii_case(&expected)
                                } else {
                                    p == expected
                                }
                            })
                    }) {
                        return Ok::<_, anyhow::Error>(());
                    }
                }
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }).await;
    // Do not leave an extension manager page open in the guest backend.
    let _ = tokio::time::timeout(Duration::from_secs(1), http_client.get(format!("{base}/json/close/{}", target.id)).send()).await;
    verification
        .context("Browser did not confirm the unpacked adblock extension is enabled; use Chromium/Chrome for Testing or Edge WebView2")?
}

async fn wait_for_cdp_ready(
    child: Child,
    cdp_port: u16,
    wv2_ctrl_port: Option<u16>,
    active_backend: BrowserBackendInfo,
    http_client: &reqwest::Client,
    profile_dir: PathBuf,
) -> Result<HeadlessInstance> {
    // Child::drop does not terminate a process. Guard all error and async
    // cancellation paths, not just the timeout branch.
    struct StartupChild(Option<Child>);
    impl Drop for StartupChild {
        fn drop(&mut self) {
            if let Some(child) = &mut self.0 {
                let _ = child.kill();
                let _ = child.wait();
            }
        }
    }
    let mut child = StartupChild(Some(child));
    let stderr_buf = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    if let Some(stderr) = child.0.as_mut().unwrap().stderr.take() {
        let buf_clone = stderr_buf.clone();
        std::thread::spawn(move || {
            let reader = std::io::BufReader::new(stderr);
            for line in reader.lines().map_while(Result::ok) {
                debug!("[browservice-browser] {line}");
                if let Ok(mut b) = buf_clone.lock() {
                    if b.len() >= 16 {
                        b.remove(0);
                    }
                    b.push(line);
                }
            }
        });
    }

    let version_url = format!("http://127.0.0.1:{cdp_port}/json/version");
    let deadline = Instant::now() + Duration::from_secs(12);

    while Instant::now() < deadline {
        if let Ok(Some(status)) = child.0.as_mut().unwrap().try_wait() {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let tail = stderr_buf.lock().map(|b| b.join(" ; ")).unwrap_or_default();
            return Err(anyhow!(
                "headless browser exited prematurely ({status}){}",
                if tail.is_empty() {
                    String::new()
                } else {
                    format!(": {tail}")
                }
            ));
        }
        if let Ok(resp) = http_client.get(&version_url).send().await {
            if resp.status().is_success() {
                let version: serde_json::Value = resp.json().await.unwrap_or_default();
                let browser_ws_url = version
                    .get("webSocketDebuggerUrl")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                // `std::env::temp_dir()` on our Linux-targeted APE build falls back to `/tmp`
                // even when the APE is running on Windows. That POSIX path is not a valid
                // download directory for the native WebView2/Chromium child process. Prefer
                // Windows' actual TEMP/TMP environment paths and convert them into Cosmopolitan's
                // `/c/...` representation before passing them back through `to_native_os_path`.
                let download_dir_result = (|| -> Result<PathBuf> {
                    let temp_root = if is_windows_host() {
                        ["TEMP", "TMP"]
                            .into_iter()
                            .filter_map(|key| std::env::var(key).ok())
                            .map(|raw| PathBuf::from(normalize_host_path(&raw)))
                            .find(|path| path.is_absolute() && path.is_dir())
                            .ok_or_else(|| anyhow!("Windows TEMP/TMP directory is unavailable"))?
                    } else {
                        std::env::temp_dir()
                    };
                    let dir = temp_root.join(format!("retroweb_dl_{}_{}", std::process::id(), cdp_port));
                    let _ = std::fs::remove_dir_all(&dir);
                    std::fs::create_dir_all(&dir)?;
                    Ok(dir)
                })();
                let download_dir = match download_dir_result {
                    Ok(dir) => dir,
                    Err(err) => {
                        return Err(err);
                    }
                };
                return Ok(HeadlessInstance {
                    child: child.0.take().unwrap(),
                    cdp_port,
                    wv2_ctrl_port,
                    browser_ws_url,
                    download_dir,
                    profile_dir,
                    active_backend,
                });
            }
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
    }

    let tail = stderr_buf.lock().map(|b| b.join(" ; ")).unwrap_or_default();
    Err(anyhow!(
        "Timed out waiting for local CDP on 127.0.0.1:{cdp_port}{}",
        if tail.is_empty() {
            String::new()
        } else {
            format!(": {tail}")
        }
    ))
}

fn spawn_browser_download_watcher(
    browser_ws_url: String,
    download_dir: PathBuf,
    downloads: Arc<Mutex<HashMap<String, Arc<DownloadRecord>>>>,
    windows: Arc<Mutex<HashMap<String, Arc<TabHandle>>>>,
) {
    tokio::spawn(async move {
        let mut ws = match CdpSocket::connect(&browser_ws_url).await {
            Ok(ws) => ws,
            Err(e) => {
                warn!("Unable to attach browser-level CDP download watcher: {e:#}");
                return;
            }
        };
        let download_path = to_native_os_path(&download_dir);
        let _ = ws
            .send_command(
                1,
                "Browser.setDownloadBehavior",
                serde_json::json!({
                    "behavior": "allowAndName",
                    "downloadPath": download_path,
                    "eventsEnabled": true
                }),
            )
            .await;
        let mut last_cleanup = Instant::now();
        loop {
            match tokio::time::timeout(Duration::from_secs(20), ws.read_frame()).await {
                Ok(Ok(bytes)) if !bytes.is_empty() => {
                    if let Ok(msg) = serde_json::from_slice::<serde_json::Value>(&bytes) {
                        if msg.get("method").and_then(|m| m.as_str())
                            == Some("Browser.downloadWillBegin")
                        {
                            let guid = msg
                                .pointer("/params/guid")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string();
                            let filename = msg
                                .pointer("/params/suggestedFilename")
                                .and_then(|v| v.as_str())
                                .unwrap_or("download")
                                .to_string();
                            if !guid.is_empty() {
                                let rec = get_or_create_download(
                                    &downloads,
                                    &download_dir,
                                    &guid,
                                    &filename,
                                )
                                .await;
                                if !rec.notified.swap(true, Ordering::Relaxed) {
                                    let notice = DownloadNotice {
                                        guid,
                                        filename: rec.filename.clone(),
                                    };
                                    notify_download_owner(&windows, &msg, notice).await;
                                }
                            }
                        } else if msg.get("method").and_then(|m| m.as_str())
                            == Some("Browser.downloadProgress")
                        {
                            let guid = msg
                                .pointer("/params/guid")
                                .and_then(|v| v.as_str())
                                .unwrap_or("");
                            let state = msg
                                .pointer("/params/state")
                                .and_then(|v| v.as_str())
                                .unwrap_or("inProgress");
                            let rec = downloads.lock().await.get(guid).cloned();
                            if let Some(rec) = rec {
                                if let Some(actual_path) = msg
                                    .pointer("/params/filePath")
                                    .and_then(|v| v.as_str())
                                    .filter(|path| !path.is_empty())
                                {
                                    if let Ok(mut path) = rec.file_path.write() {
                                        *path = PathBuf::from(actual_path);
                                    }
                                    debug!("CDP download {guid} completed at {actual_path}");
                                }
                                let total = msg
                                    .pointer("/params/totalBytes")
                                    .and_then(|v| v.as_u64())
                                    .unwrap_or(0);
                                let received = msg
                                    .pointer("/params/receivedBytes")
                                    .and_then(|v| v.as_u64())
                                    .unwrap_or(0);
                                let dl_state = if state == "completed" {
                                    info!(
                                        "CDP download {guid} completed: {received}/{total} bytes"
                                    );
                                    StreamDlState::Completed
                                } else if state == "canceled" || state == "interrupted" {
                                    let path = rec
                                        .file_path
                                        .read()
                                        .map(|path| path.display().to_string())
                                        .unwrap_or_else(|_| "<path lock poisoned>".to_string());
                                    warn!("CDP download {guid} {state}: {received}/{total} bytes at {path}");
                                    StreamDlState::Canceled
                                } else {
                                    StreamDlState::InProgress
                                };
                                let _ = rec.progress_tx.send(StreamDlProgress {
                                    state: dl_state,
                                    received_bytes: received,
                                    total_bytes: total,
                                });
                            }
                        }
                    }
                }
                Ok(Err(e)) => {
                    warn!("Browser-level CDP download watcher stopped: {e:#}");
                    break;
                }
                _ => {}
            }
            if last_cleanup.elapsed() >= Duration::from_secs(60) {
                last_cleanup = Instant::now();
                let mut map = downloads.lock().await;
                map.retain(|_, rec| rec.created_at.elapsed() < Duration::from_secs(1800));
            }
        }
    });
}

async fn get_or_create_download(
    downloads: &Arc<Mutex<HashMap<String, Arc<DownloadRecord>>>>,
    download_dir: &Path,
    guid: &str,
    filename: &str,
) -> Arc<DownloadRecord> {
    let mut map = downloads.lock().await;
    if let Some(existing) = map.get(guid) {
        return existing.clone();
    }
    let (tx, rx) = watch::channel(StreamDlProgress {
        total_bytes: 0,
        received_bytes: 0,
        state: StreamDlState::InProgress,
    });
    let rec = Arc::new(DownloadRecord {
        filename: sanitize_download_filename(filename),
        file_path: Arc::new(RwLock::new(download_dir.join(guid))),
        progress_tx: tx,
        progress_rx: rx,
        notified: AtomicBool::new(false),
        created_at: Instant::now(),
        owner: std::sync::Mutex::new(None),
    });
    map.insert(guid.to_string(), rec.clone());
    rec
}

async fn notify_download_owner(
    windows: &Arc<Mutex<HashMap<String, Arc<TabHandle>>>>,
    msg: &serde_json::Value,
    notice: DownloadNotice,
) {
    let url = msg
        .pointer("/params/url")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    let wins = windows.lock().await;
    // Browser.downloadWillBegin identifies the initiating top frame. Prefer
    // that target to URL guessing so simultaneous clients remain independent.
    let frame_id = msg.pointer("/params/frameId").and_then(|v| v.as_str()).unwrap_or("");
    let matching = wins.iter().find_map(|(wid, tab)| {
        if !frame_id.is_empty() && tab.target_id == frame_id {
            if tab.client_connected.load(Ordering::Relaxed) {
                return Some((wid.clone(), tab.clone()));
            }
            if let Some(parent) = tab.opener_wid.as_ref().and_then(|id| wins.get(id).map(|t| (id.clone(), t.clone()))) {
                return Some(parent);
            }
        }
        None
    }).or_else(|| wins.iter().find_map(|(wid, tab)| {
        let (cur, _, _) = tab.snapshot_meta();
        if !url.is_empty() && cur.starts_with(url) {
            Some((wid.clone(), tab.clone()))
        } else {
            None
        }
    }));
    let target = matching
        .or_else(|| {
            wins.iter()
                .find(|(_, t)| t.client_connected.load(Ordering::Relaxed))
                .map(|(w, t)| (w.clone(), t.clone()))
        })
        .or_else(|| {
            wins.iter().find_map(|(_, tab)| {
                tab.opener_wid.as_ref().and_then(|parent_wid| {
                    wins.get(parent_wid)
                        .map(|parent| (parent_wid.clone(), parent.clone()))
                })
            })
        });
    if let Some((_, tab)) = target {
        tab.pending_downloads.lock().await.push_back(notice);
    }
}

fn sanitize_download_filename(filename: &str) -> String {
    let base = filename
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(filename)
        .trim();
    let filtered: String = base
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
        .collect();
    let cleaned = filtered.trim_matches('.').trim();
    if cleaned.is_empty() {
        "download".to_string()
    } else {
        cleaned.chars().take(180).collect()
    }
}

fn infer_download_mime(filename: &str) -> &'static str {
    match filename
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "txt" | "log" | "csv" => "text/plain",
        "html" | "htm" => "text/html",
        "json" => "application/json",
        "pdf" => "application/pdf",
        "zip" => "application/zip",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "xml" => "application/xml",
        _ => "application/octet-stream",
    }
}

fn allocate_ephemeral_loopback_port() -> Result<u16> {
    let listener = std::net::TcpListener::bind("127.0.0.1:0")?;
    let port = listener.local_addr()?.port();
    drop(listener);
    Ok(port)
}

// ============================================================================
// Keyboard & Mouse Input Mapping
// ============================================================================

fn mouse_button_name(btn_code: u32) -> &'static str {
    match btn_code {
        1 => "middle",
        2 => "right",
        _ => "left",
    }
}

fn mouse_move_button_name(buttons: i32) -> &'static str {
    if buttons & 1 != 0 {
        "left"
    } else if buttons & 2 != 0 {
        "right"
    } else if buttons & 4 != 0 {
        "middle"
    } else {
        "none"
    }
}

fn map_browser_key(raw_key: &str, vk_hint: i32, modifiers: i32) -> (String, String, String, i32) {
    let has_ctrl_or_alt = (modifiers & (1 | 2 | 4)) != 0;
    match raw_key {
        "Enter" | "Return" => ("Enter".into(), "Enter".into(), "\r".into(), 13),
        "Backspace" => ("Backspace".into(), "Backspace".into(), String::new(), 8),
        "Tab" => ("Tab".into(), "Tab".into(), String::new(), 9),
        "Escape" | "Esc" => ("Escape".into(), "Escape".into(), String::new(), 27),
        "Delete" | "Del" => ("Delete".into(), "Delete".into(), String::new(), 46),
        "Insert" => ("Insert".into(), "Insert".into(), String::new(), 45),
        "ArrowUp" | "Up" => ("ArrowUp".into(), "ArrowUp".into(), String::new(), 38),
        "ArrowDown" | "Down" => ("ArrowDown".into(), "ArrowDown".into(), String::new(), 40),
        "ArrowLeft" | "Left" => ("ArrowLeft".into(), "ArrowLeft".into(), String::new(), 37),
        "ArrowRight" | "Right" => ("ArrowRight".into(), "ArrowRight".into(), String::new(), 39),
        "PageUp" | "Prior" => ("PageUp".into(), "PageUp".into(), String::new(), 33),
        "PageDown" | "Next" => ("PageDown".into(), "PageDown".into(), String::new(), 34),
        "Home" => ("Home".into(), "Home".into(), String::new(), 36),
        "End" => ("End".into(), "End".into(), String::new(), 35),
        " " | "Spacebar" | "Space" => (
            " ".into(),
            "Space".into(),
            if has_ctrl_or_alt {
                String::new()
            } else {
                " ".into()
            },
            32,
        ),
        s if s.chars().count() == 1 => {
            let ch = s.chars().next().unwrap();
            let upper = ch.to_ascii_uppercase();
            let (code, vk) = if ch.is_ascii_alphabetic() {
                (format!("Key{upper}"), upper as i32)
            } else if ch.is_ascii_digit() {
                (format!("Digit{ch}"), ch as i32)
            } else {
                let vk = if vk_hint > 0 { vk_hint } else { ch as i32 };
                (String::new(), vk)
            };
            let text = if has_ctrl_or_alt {
                String::new()
            } else {
                ch.to_string()
            };
            (s.to_string(), code, text, vk)
        }
        other => (other.to_string(), other.to_string(), String::new(), vk_hint),
    }
}

// ============================================================================
// URL Helpers & Zero-Topbar Multi-Window Client HTML
// ============================================================================

fn percent_encode(input: &str) -> String {
    let mut out = String::with_capacity(input.len() + 16);
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
        } else if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
            out.push(bytes[i]);
            i += 1;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn viewport_screenshot_params() -> serde_json::Value {
    // Omitting `clip` is important: with a scrolled page, a clipped CDP capture can
    // leave Chromium's viewport-offset transform applied and shift later frames.
    serde_json::json!({ "format": "jpeg", "quality": 82 })
}

fn is_popup_target_candidate(
    target_type: &str,
    opener_id: &str,
    parent_target_id: &str,
    has_recent_window_open_hint: bool,
) -> bool {
    target_type == "page" && (opener_id == parent_target_id || has_recent_window_open_hint)
}

fn extract_bv_pop_param(path_and_query: &str) -> (String, Option<String>) {
    let Some((path, query)) = path_and_query.split_once('?') else {
        return (path_and_query.to_string(), None);
    };
    let mut pop_wid = None;
    let mut kept = Vec::new();
    for pair in query.split('&') {
        if pair.is_empty() {
            continue;
        }
        if let Some(val) = pair.strip_prefix("__bv_pop=") {
            pop_wid = Some(percent_decode(val));
        } else {
            kept.push(pair);
        }
    }
    let clean = if kept.is_empty() {
        path.to_string()
    } else {
        format!("{path}?{}", kept.join("&"))
    };
    (clean, pop_wid)
}

pub fn infer_real_target_url(host: &str, path_and_query: &str) -> String {
    let clean_host = host
        .split(':')
        .next()
        .unwrap_or(host)
        .trim()
        .to_ascii_lowercase();
    let pq = if path_and_query.starts_with('/') {
        path_and_query.to_string()
    } else {
        format!("/{path_and_query}")
    };
    format!("https://{clean_host}{pq}")
}

pub fn to_browservice_proxy_url(real_url: &str, virtual_port: u16, url_prefix: &str) -> String {
    if let Ok(parsed) = url::Url::parse(real_url) {
        if let Some(h) = parsed.host_str() {
            let mut pq = parsed.path().to_string();
            if pq.is_empty() {
                pq.push('/');
            }
            if let Some(q) = parsed.query() {
                pq.push('?');
                pq.push_str(q);
            }
            if let Some(frag) = parsed.fragment() {
                pq.push('#');
                pq.push_str(frag);
            }
            return format!("{url_prefix}http://{h}:{virtual_port}{pq}");
        }
    }
    real_url.to_string()
}

fn compute_address_bar_redirect(
    req_host: &str,
    req_path_and_query: &str,
    actual_url: &str,
    virtual_port: u16,
    url_prefix: &str,
) -> Option<String> {
    let parsed = url::Url::parse(actual_url).ok()?;
    let scheme = parsed.scheme();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let actual_host = parsed.host_str()?.to_ascii_lowercase();
    let mut actual_pq = parsed.path().to_string();
    if actual_pq.is_empty() {
        actual_pq.push('/');
    }
    if let Some(q) = parsed.query() {
        actual_pq.push('?');
        actual_pq.push_str(q);
    }

    let clean_req_host = req_host
        .split(':')
        .next()
        .unwrap_or(req_host)
        .to_ascii_lowercase();
    let clean_req_pq = if req_path_and_query.is_empty() {
        "/"
    } else {
        req_path_and_query
    };

    if actual_host != clean_req_host || actual_pq != clean_req_pq {
        Some(format!(
            "{url_prefix}http://{actual_host}:{virtual_port}{actual_pq}"
        ))
    } else {
        None
    }
}

fn urls_equivalent(a: &str, b: &str) -> bool {
    let Ok(ua) = url::Url::parse(a) else {
        return a == b;
    };
    let Ok(ub) = url::Url::parse(b) else {
        return a == b;
    };
    let ha = ua.host_str().unwrap_or("").to_ascii_lowercase();
    let hb = ub.host_str().unwrap_or("").to_ascii_lowercase();
    let pa = if ua.path().is_empty() { "/" } else { ua.path() };
    let pb = if ub.path().is_empty() { "/" } else { ub.path() };
    ha == hb && pa == pb && ua.query() == ub.query()
}

fn short_hash(s: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in s.bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

fn parse_query_map(q: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for pair in q.split('&') {
        if pair.is_empty() {
            continue;
        }
        let (k, v) = match pair.split_once('=') {
            Some((k, v)) => (k, v),
            None => (pair, ""),
        };
        out.insert(percent_decode(k), percent_decode(v));
    }
    out
}

// JScript 5.0 on Windows 98 can crash when closure callbacks are repeatedly
// created. Scope the alternative client to that old browser/OS combination;
// the IE5 Windows 2000 and newer-browser clients remain unchanged.
fn needs_win98_jscript_client(user_agent: Option<&str>) -> bool {
    let ua = user_agent.unwrap_or("").to_ascii_lowercase();
    (ua.contains("windows 98") || ua.contains("win98")) && ua.contains("msie 5.0")
}

// Windows 3.1 / 3.11 uses the 16-bit IE5 engine, which can lack DOM methods
// present in the identically named 32-bit browser. Do not change Win98/2000.
fn needs_win311_jscript_client(user_agent: Option<&str>) -> bool {
    let ua=user_agent.unwrap_or("").to_ascii_lowercase();
    ua.contains("msie 5.0") && (ua.contains("windows 3.") || ua.contains("windows 3 ") ||
        ua.contains("win16") || ua.contains("win 3.") || ua.contains("win3."))
}

fn js_string_literal(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string())
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

// Transport replies are parsed as JSON and then embedded as a script-safe
// object literal. Never inject an untrusted title, URL or error as raw HTML.
fn win311_action_frame_response(response: HttpResponse, seq: u64) -> HttpResponse {
    let value = if response.status == 200 {
        serde_json::from_slice::<serde_json::Value>(&response.body).unwrap_or(serde_json::Value::Null)
    } else { serde_json::Value::Null };
    let json = serde_json::to_string(&value).unwrap_or_else(|_| "null".to_string())
        .replace('<', "\\u003c").replace('>', "\\u003e").replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028").replace('\u{2029}', "\\u2029");
    let body = format!("<!DOCTYPE html><html><head><meta http-equiv=\"Cache-Control\" content=\"no-cache\"></head><body><script language=\"JavaScript\" type=\"text/javascript\">try {{ parent.bvWin311ActionDone({seq}, {json}); }} catch (e) {{}}</script></body></html>");
    HttpResponse::ok("text/html; charset=utf-8", body, "browservice-win311-action")
        .with_header("Cache-Control", "no-store, no-cache, must-revalidate")
        .with_header("Pragma", "no-cache")
}

fn render_browservice_win98_client_html(
    target_url: &str, page_title: &str, popup_wid: Option<&str>, virtual_port: u16, url_prefix: &str,
) -> String {
    render_browservice_old_ie_client_html(target_url,page_title,popup_wid,virtual_port,url_prefix,false,false)
}

fn render_browservice_win311_client_html(
    target_url: &str, page_title: &str, popup_wid: Option<&str>, virtual_port: u16, url_prefix: &str, routed_ppp: bool,
) -> String {
    render_browservice_old_ie_client_html(target_url,page_title,popup_wid,virtual_port,url_prefix,true,routed_ppp)
}

fn render_browservice_old_ie_client_html(
    target_url: &str, page_title: &str, popup_wid: Option<&str>, virtual_port: u16, url_prefix: &str, win311: bool, routed_ppp: bool,
) -> String {
    // The shell markup is independent of the popup ID; do not put untrusted
    // popup data in the original script that we are about to replace.
    let mut html = render_browservice_client_html(target_url, page_title, None, virtual_port, url_prefix);
    if win311 {
        let marker = "  <iframe id=\"bvdownload\"";
        assert_eq!(html.matches(marker).count(), 1, "Win311 download frame marker");
        html = html.replacen(marker, "  <iframe id=\"bvaction\" name=\"bvaction\" title=\"input\" style=\"position:absolute;width:1px;height:1px;left:-10000px;top:-10000px;border:0;\"></iframe>\n  <iframe id=\"bvdownload\"", 1);
    }
    if routed_ppp && win311 {
        let marker = "  <iframe id=\"bvdownload\"";
        assert_eq!(html.matches(marker).count(), 1);
        html = html.replacen(marker, "  <iframe id=\"bvpatch\" name=\"bvpatch\" title=\"updates\" style=\"position:absolute;width:1px;height:1px;left:-10000px;top:-10000px;border:0;\"></iframe>\n  <iframe id=\"bvdownload\"", 1);
    }
    let host = url::Url::parse(target_url).ok().and_then(|u| u.host_str().map(str::to_string))
        .unwrap_or_else(|| "example.com".to_string());
    let base = format!("{url_prefix}http://{host}:{virtual_port}/__bv__");
    let frame = format!("{base}/frame.jpg?u={}{}", percent_encode(target_url), if routed_ppp {"&delta=1"} else {""});
    let act = format!("{base}/{}?u={}", if win311 { "act-frame" } else { "act" }, percent_encode(target_url));
    let template_source = include_str!("browservice_win98.js");
    let mut template = template_source.to_string();
    if win311 {
        const LOOKUP: &str = r#"function bvElement(id) {
  var item = null;
  try { item = document.all[id]; } catch (e) {}
  try { if (!item) item = document.all(id); } catch (e2) {}
  try { if (!item) item = document.all.item(id); } catch (e3) {}
  try { if (!item) item = window[id]; } catch (e4) {}
  return item || null;
}
  var stage = bvElement("#;
        template = template_source
            .replace("Windows 98 IE 5.0 client", "Windows 3.11 IE 5.0 client")
            .replace("  var stage = document.getElementById(", LOOKUP)
            .replace("document.getElementById(", "bvElement(")
            // If a 16-bit IE build treats timer callbacks as text even when
            // the browser identifies itself as IE5, stringifying a function
            // can yield "[native code]", which is not executable JScript.
            // These callbacks are global in the old-IE client specifically so
            // legacy string timers can refer to them without closures.
            .replace("setTimeout(pumpFrames, 16)", "setTimeout(\"pumpFrames()\", 16)")
            .replace("setTimeout(bvFlushMove, 32)", "setTimeout(\"bvFlushMove()\", 32)")
            .replace("setTimeout(bvFlushWheel, 16)", "setTimeout(\"bvFlushWheel()\", 16)")
            .replace("setTimeout(bvFinishResize, 80)", "setTimeout(\"bvFinishResize()\", 80)")
            .replace("setInterval(bvPoll, 800)", "setInterval(\"bvPoll()\", 800)");
        let start = template.find("  function drainActQueue() {").expect("Win311 queue start");
        let end = template.find("  // Synchronous only on the old JScript path.").expect("Win311 queue end");
        assert!(start < end);
        template.replace_range(start..end, include_str!("browservice_win311_transport.js"));
    }
    if routed_ppp {
        if win311 {
            let poll = "setInterval(\"bvPoll()\", 800)";
            assert_eq!(template.matches(poll).count(),1);
            template = template.replacen(poll,"setInterval(\"bvPoll()\", 2500)",1);
        }
        let loaded=template.find("  function bvFrameLoaded(idx) {").expect("frame loaded");
        let failed=template.find("  function bvFrameFailed(idx) {").expect("frame failed");
        let section=&template[loaded..failed];
        assert_eq!(section.matches("    pumpFrames();").count(),1);
        let section=section.replacen("    pumpFrames();", "    bvPppBegin();",1);
        template.replace_range(loaded..failed,&section);
        let needle="  function enqueueAct(qs, coalesceKind) {";
        assert_eq!(template.matches(needle).count(),1);
        template=template.replacen(needle,"  function enqueueAct(qs, coalesceKind) {\n    bvPppInterrupt(qs);",1);
        let resize="    if (!loading) pumpFrames();";
        assert_eq!(template.matches(resize).count(),1);
        template=template.replacen(resize,"    bvPppReset();",1);
        let marker="  var bvFrameBase = ";
        assert_eq!(template.matches(marker).count(),1);
        let delta_client=include_str!("browservice_ppp_delta_client.js").replace("__BV_PPP_WIN311__",if win311 {"true"} else {"false"});
        template=template.replacen(marker,&format!("{}\n{marker}",delta_client),1);
    }
    let (before, rest) = template.split_once("__BV_PRESET_WID__").expect("Win98 wid placeholder");
    let (between1, rest) = rest.split_once("__BV_FRAME_BASE__").expect("Win98 frame placeholder");
    let (between2, after) = rest.split_once("__BV_ACT_BASE__").expect("Win98 action placeholder");
    let script = format!("{before}{}{between1}{}{between2}{}{after}", js_string_literal(popup_wid.unwrap_or("")), js_string_literal(&frame), js_string_literal(&act));
    let start_tag = "<script language=\"JavaScript\" type=\"text/javascript\">";
    let (head, rest) = html.split_once(start_tag).expect("viewport script opening tag");
    let (_, tail) = rest.split_once("</script>").expect("viewport script closing tag");
    format!("{head}{start_tag}\n{script}\n</script>{tail}")
}

fn render_browservice_client_html(
    target_url: &str,
    page_title: &str,
    popup_wid: Option<&str>,
    virtual_port: u16,
    url_prefix: &str,
) -> String {
    let host_for_bv = url::Url::parse(target_url)
        .ok()
        .and_then(|u| u.host_str().map(|s| s.to_string()))
        .unwrap_or_else(|| "example.com".to_string());

    let encoded_u = percent_encode(target_url);
    let base_bv = format!("{url_prefix}http://{host_for_bv}:{virtual_port}/__bv__");
    let frame_base = format!("{base_bv}/frame.jpg?u={encoded_u}");
    let act_base = format!("{base_bv}/act?u={encoded_u}");
    let ismap_href = format!("{base_bv}/ismap?u={encoded_u}");
    let safe_title = html_escape(if page_title.is_empty() {
        target_url
    } else {
        page_title
    });
    let preset_wid_js = popup_wid
        .map(|w| w.replace('\\', "\\\\").replace('"', "\\\""))
        .unwrap_or_default();

    format!(
        r#"<!DOCTYPE html>
<html>
<head>
<meta http-equiv="X-UA-Compatible" content="IE=edge">
<title>{safe_title}</title>
<style type="text/css">
html, body {{
  margin: 0;
  padding: 0;
  width: 100%;
  height: 100%;
  overflow: hidden;
  background: #ffffff;
}}
#bvstage {{
  position: relative;
  width: 100%;
  height: 100%;
  overflow: hidden;
  outline: none;
}}
.bvf {{
  position: absolute;
  left: 0;
  top: 0;
  width: 100%;
  height: 100%;
  border: 0;
  margin: 0;
  padding: 0;
  display: block;
  user-select: none;
  -webkit-user-drag: none;
}}
#bvpopbar {{
  position: absolute;
  top: 8px;
  right: 8px;
  z-index: 9;
  display: none;
  background: #ffffe1;
  color: #000000;
  border: 1px solid #000000;
  padding: 4px 8px;
  font-family: Tahoma, Arial, sans-serif;
  font-size: 12px;
  cursor: pointer;
}}
</style>
</head>
<body scroll="no">
<noscript><a href="{ismap_href}"><img src="{frame_base}&w=1024&h=768&poll=0" width="1024" height="768" ismap border="0"></a></noscript>
<div id="bvstage" tabindex="0">
  <img id="bva" class="bvf" style="z-index:2;visibility:hidden;" alt="" ondragstart="return false;">
  <img id="bvb" class="bvf" style="z-index:1;visibility:hidden;" alt="" ondragstart="return false;">
  <iframe id="bvdownload" title="download" style="position:absolute;width:1px;height:1px;left:-10000px;top:-10000px;border:0;"></iframe>
  <textarea id="bvclipboard" style="position:absolute;left:-10000px;top:-10000px;width:1px;height:1px;"></textarea>
  <div id="bvpopbar"></div>
</div>
<script language="JavaScript" type="text/javascript">
<!--
(function() {{
  var presetWid = "{preset_wid_js}";
  var bvWinId = "";
  try {{
    if (presetWid) {{
      bvWinId = presetWid;
      window.name = "__bv_wid_" + bvWinId;
      if (window.history && window.history.replaceState) {{
        var cleaned = window.location.href.replace(/([?&])__bv_pop=[^&#]*(&?)/, function(m, p1, p2) {{
          return p2 ? p1 : "";
        }});
        window.history.replaceState(null, document.title, cleaned);
      }}
    }} else if (typeof window.name === "string" && window.name.indexOf("__bv_wid_") === 0) {{
      bvWinId = window.name.substring(9);
    }} else {{
      bvWinId = "w" + (new Date().getTime()) + "_" + Math.floor(Math.random() * 1000000);
      window.name = "__bv_wid_" + bvWinId;
    }}
  }} catch (e) {{
    bvWinId = presetWid || ("w" + (new Date().getTime()) + "_" + Math.floor(Math.random() * 1000000));
  }}

  // IE5's JScript 5.0/5.1 predates encodeURIComponent. escape() is
  // available there and exposes UTF-16 code units without charCodeAt, also a
  // JScript 5.5 addition. Encode query values as UTF-8, not legacy %uXXXX.
  function bvEncode(value) {{
    if (typeof encodeURIComponent === "function") {{
      try {{ return encodeURIComponent(value); }} catch (e) {{}}
    }}
    var s = String(value), out = "", safe = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_.!~*'()";
    function byteHex(n) {{
      var h = n.toString(16).toUpperCase();
      return "%" + (h.length < 2 ? "0" : "") + h;
    }}
    function codeUnit(ch) {{
      var e = escape(ch);
      if (e.charAt(0) !== "%") return -1;
      return parseInt(e.charAt(1) === "u" ? e.substring(2) : e.substring(1), 16);
    }}
    for (var i = 0; i < s.length; i++) {{
      var ch = s.charAt(i), cp = codeUnit(ch);
      if (cp < 0) {{
        out += safe.indexOf(ch) >= 0 ? ch : (ch === "+" ? "%2B" : (ch === "/" ? "%2F" : "%40"));
        continue;
      }}
      if (cp < 128 && safe.indexOf(ch) >= 0) {{ out += ch; continue; }}
      if (cp >= 55296 && cp <= 56319) {{
        var next = i + 1 < s.length ? codeUnit(s.charAt(i + 1)) : -1;
        if (next >= 56320 && next <= 57343) {{ cp = 65536 + (cp - 55296) * 1024 + next - 56320; i++; }}
        else cp = 65533;
      }} else if (cp >= 56320 && cp <= 57343) cp = 65533;
      if (cp < 128) out += byteHex(cp);
      else if (cp < 2048) out += byteHex(192 | (cp >> 6)) + byteHex(128 | (cp & 63));
      else if (cp < 65536) out += byteHex(224 | (cp >> 12)) + byteHex(128 | ((cp >> 6) & 63)) + byteHex(128 | (cp & 63));
      else out += byteHex(240 | (cp >> 18)) + byteHex(128 | ((cp >> 12) & 63)) + byteHex(128 | ((cp >> 6) & 63)) + byteHex(128 | (cp & 63));
    }}
    return out;
  }}
  // push/shift were also introduced in JScript 5.5. Do not modify Array's
  // prototype: the viewport's queue can use indexed writes and this helper.
  function bvShift(a) {{
    if (!a.length) return null;
    var item = a[0];
    for (var i = 1; i < a.length; i++) a[i - 1] = a[i];
    a.length = a.length - 1;
    return item;
  }}

  var bvFrameBase = "{frame_base}&wid=" + bvEncode(bvWinId);
  var bvActBase = "{act_base}&wid=" + bvEncode(bvWinId);
  var stage = document.getElementById("bvstage");
  var popBar = document.getElementById("bvpopbar");
  var downloadFrame = document.getElementById("bvdownload");
  var clipboardBox = document.getElementById("bvclipboard");
  var imgs = [document.getElementById("bva"), document.getElementById("bvb")];
  var frontIdx = 0;
  var loading = false;
  var firstFrameLoaded = false;
  var forceImmediate = true;
  var reqSeq = 0;
  var streamId = "s" + (new Date().getTime()) + "_" + Math.floor(Math.random() * 100000);
  var curW = 0, curH = 0;
  var lastX = 0, lastY = 0;
  var lastBtn = 0;
  var pressedButtons = 0;
  var navigating = false;
  var blockedPopups = [];
  var popupAttemptSeq = 0;
  var popupAttempts = {{}};

  function finishPopupAttempt(id, opened) {{
    var attempt = popupAttempts[id];
    if (!attempt) return;
    delete popupAttempts[id];
    if (!opened) {{
      blockedPopups[blockedPopups.length] = {{ url: attempt.url, name: "_blank", feat: "" }};
      renderBlockedPopupBar();
    }}
    if (attempt.frame && attempt.frame.parentNode) {{
      try {{ attempt.frame.parentNode.removeChild(attempt.frame); }} catch (e) {{}}
    }}
  }}
  window.__bvPopupAttemptResult = finishPopupAttempt;

  function popupJsString(value) {{
    return "\"" + String(value)
      .replace(/\\/g, "\\\\")
      .replace(/"/g, "\\\"")
      .replace(/\r/g, "\\r")
      .replace(/\n/g, "\\n") + "\"";
  }}

  function bvDims() {{
    var de = document.documentElement;
    // The local stage has the iframe's dimensions, not the outer window's.
    // Older IE may report outer-window metrics; use the embedding element
    // when it is accessible, without crossing origin boundaries.
    var frame = null;
    try {{ if (window.parent !== window) frame = window.frameElement; }} catch (e) {{}}
    var w = (frame && frame.clientWidth) || (stage && (stage.clientWidth || stage.offsetWidth)) || (de && de.clientWidth) || document.body.clientWidth || window.innerWidth || 1024;
    var h = (frame && frame.clientHeight) || (stage && (stage.clientHeight || stage.offsetHeight)) || (de && de.clientHeight) || document.body.clientHeight || window.innerHeight || 768;
    w = Math.max(1, Math.min(3840, w));
    h = Math.max(1, Math.min(2160, h));
    return {{ w: Math.round(w), h: Math.round(h) }};
  }}

  function openClientPopup(p) {{
    if (!p || !p.url) return;
    var id = "popup_" + (++popupAttemptSeq);
    var frame = document.createElement("iframe");
    frame.style.position = "absolute";
    frame.style.width = "1px";
    frame.style.height = "1px";
    frame.style.left = "-10000px";
    frame.style.top = "-10000px";
    frame.style.border = "0";
    frame.style.display = "none";
    popupAttempts[id] = {{ url: p.url, frame: frame }};
    try {{
      stage.appendChild(frame);
      var popupDoc = frame.contentWindow.document;
      var js = "window.onload=function(){{var w=window.open(" + popupJsString(p.url) + ", '_blank');try{{parent.__bvPopupAttemptResult('" + id + "',!!w);}}catch(e){{}}}};";
      popupDoc.open();
      popupDoc.write("<html><head><script type='text/javascript'>" + js + "</scr" + "ipt></head><body></body></html>");
      popupDoc.close();
      setTimeout(function() {{ finishPopupAttempt(id, false); }}, 2000);
    }} catch (e) {{
      finishPopupAttempt(id, false);
    }}
  }}

  function renderBlockedPopupBar() {{
    if (!popBar) return;
    if (blockedPopups.length === 0) {{
      popBar.style.display = "none";
      return;
    }}
    popBar.innerHTML = "Popup window requested (" + blockedPopups.length + ") &mdash; <u>Click to open</u>";
    popBar.style.display = "block";
  }}

  if (popBar) {{
    popBar.onmousedown = function(ev) {{
      ev = ev || window.event;
      if (ev.stopPropagation) ev.stopPropagation();
      ev.cancelBubble = true;
    }};
    popBar.onmouseup = function(ev) {{
      ev = ev || window.event;
      if (ev.stopPropagation) ev.stopPropagation();
      ev.cancelBubble = true;
    }};
    popBar.onclick = function(ev) {{
      ev = ev || window.event;
      if (ev.stopPropagation) ev.stopPropagation();
      ev.cancelBubble = true;
      while (blockedPopups.length > 0) {{
        var item = bvShift(blockedPopups);
        try {{ window.open(item.url, "_blank"); }} catch (e) {{}}
      }}
      renderBlockedPopupBar();
      return false;
    }};
  }}

  function triggerClientDownload(dl) {{
    if (!dl || !dl.url || !downloadFrame) return;
    try {{ downloadFrame.src = dl.url; }} catch (e) {{}}
  }}

  function writeClientClipboard(text) {{
    try {{
      if (window.clipboardData && window.clipboardData.setData) {{ window.clipboardData.setData("Text", text || ""); return; }}
    }} catch (clipErr) {{}}
    if (!clipboardBox) return;
    try {{
      clipboardBox.value = text || "";
      clipboardBox.focus();
      clipboardBox.select();
      if (document.execCommand) document.execCommand("copy");
      if (stage && stage.focus) stage.focus();
    }} catch (e) {{}}
  }}

  function readClientClipboard() {{
    try {{
      if (window.clipboardData && window.clipboardData.getData) return window.clipboardData.getData("Text") || "";
    }} catch (clipErr) {{}}
    if (!clipboardBox) return "";
    try {{
      clipboardBox.value = "";
      clipboardBox.focus();
      if (document.execCommand) document.execCommand("paste");
      var v = clipboardBox.value || "";
      if (stage && stage.focus) stage.focus();
      return v;
    }} catch (e) {{
      try {{ if (stage && stage.focus) stage.focus(); }} catch (e2) {{}}
      return "";
    }}
  }}

  function pumpFrames() {{
    if (loading || navigating) return;
    var d = bvDims();
    var resized = (d.w !== curW || d.h !== curH);
    curW = d.w;
    curH = d.h;
    var pollFlag = (!firstFrameLoaded || forceImmediate || resized) ? "0" : "1";
    forceImmediate = false;

    var backIdx = 1 - frontIdx;
    var back = imgs[backIdx];
    var front = imgs[frontIdx];
    loading = true;
    reqSeq++;

    back.onload = function() {{
      loading = false;
      firstFrameLoaded = true;
      back.style.visibility = "visible";
      back.style.zIndex = 2;
      front.style.zIndex = 1;
      frontIdx = backIdx;
      pumpFrames();
    }};

    back.onerror = function() {{
      loading = false;
      setTimeout(pumpFrames, 16);
    }};

    back.src = bvFrameBase + "&w=" + curW + "&h=" + curH + "&poll=" + pollFlag + "&s=" + streamId + "&r=" + reqSeq;
  }}

  function makeXhr() {{
    if (window.XMLHttpRequest) return new XMLHttpRequest();
    if (window.ActiveXObject) {{
      try {{ return new ActiveXObject("Msxml2.XMLHTTP"); }} catch (e) {{
        try {{ return new ActiveXObject("Microsoft.XMLHTTP"); }} catch (e2) {{}}
      }}
    }}
    return null;
  }}

  var actQueue = [];
  var actInFlight = false;
  // IE5/JScript 5.0-5.1 may crash when clipboardData.setData is called
  // from an asynchronous callback. Keep clipboard writes in the key event.
  var bvLegacyClipboard = typeof encodeURIComponent !== "function";

  function enqueueAct(qs, coalesceKind) {{
    if (navigating) return;
    if (coalesceKind) {{
      for (var i = actQueue.length - 1; i >= 0; i--) {{
        if (actQueue[i].kind === coalesceKind) {{
          actQueue[i].qs = qs;
          drainActQueue();
          return;
        }}
        break;
      }}
    }}
    actQueue[actQueue.length] = {{ qs: qs, kind: coalesceKind || "" }};
    drainActQueue();
  }}

  function applyActionResponse(o, allowClipboard) {{
    if (o && o.title && o.title !== document.title) document.title = o.title;
    if (o && o.popups && o.popups.length) {{
      for (var pi = 0; pi < o.popups.length; pi++) openClientPopup(o.popups[pi]);
    }}
    if (o && o.downloads && o.downloads.length) {{
      for (var di = 0; di < o.downloads.length; di++) triggerClientDownload(o.downloads[di]);
    }}
    if (allowClipboard && o && typeof o.clip === "string") writeClientClipboard(o.clip);
    if (o && o.nav && !navigating) {{ navigating = true; window.location.href = o.nav; }}
  }}

  function parseActionResponse(x) {{
    if (x.status !== 200 || !x.responseText) throw new Error("Action request failed");
    return window.JSON ? JSON.parse(x.responseText) : eval("(" + x.responseText + ")");
  }}

  function drainActQueue() {{
    if (actInFlight || navigating || actQueue.length === 0) return;
    var item = bvShift(actQueue);
    var x = makeXhr();
    if (!x) return;
    actInFlight = true;
    var d = bvDims();
    x.open("GET", bvActBase + "&w=" + d.w + "&h=" + d.h + item.qs + "&_t=" + (++reqSeq), true);
    x.onreadystatechange = function() {{
      if (x.readyState === 4) {{
        actInFlight = false;
        try {{ applyActionResponse(parseActionResponse(x), !bvLegacyClipboard && !!window.clipboardData); }} catch (e) {{}}
        drainActQueue();
      }}
    }};
    x.send(null);
  }}

  // Synchronous only on the old JScript path. Waiting here can block IE until
  // the server/network responds, but setData must run inside the key event.
  // Do not overtake pending mouseup/selection actions; ask for a retry instead.
  function legacyClipboardShortcut(cut) {{
    if (actInFlight || actQueue.length || navigating) {{
      alert("The page is still processing input. Please wait a moment and try copying again.");
      return;
    }}
    if (!window.clipboardData) {{
      alert("Clipboard access is unavailable in this browser.");
      return;
    }}
    actInFlight = true;
    var copied = false;
    try {{
      var d = bvDims();
      var x = makeXhr();
      if (!x) throw new Error("XMLHTTP is unavailable");
      x.open("GET", bvActBase + "&w=" + d.w + "&h=" + d.h + "&op=copy&_t=" + (++reqSeq), false);
      x.send(null);
      var o = parseActionResponse(x);
      if (!o || o.ok !== true) throw new Error("Copy request failed");
      if (typeof o.clip !== "string" || !o.clip) {{
        applyActionResponse(o, false);
        alert("No selected text was returned. Select text and try again.");
        return;
      }}
      if (window.clipboardData.setData("Text", o.clip) === false) throw new Error("Clipboard access denied");
      copied = true;
      applyActionResponse(o, false);
      // Retrieve and write first; never delete text if clipboard access fails.
      if (cut && !navigating) {{
        var c = makeXhr();
        if (!c) throw new Error("XMLHTTP is unavailable");
        c.open("GET", bvActBase + "&w=" + d.w + "&h=" + d.h + "&op=cut&_t=" + (++reqSeq), false);
        c.send(null);
        var cutResult = parseActionResponse(c);
        if (!cutResult || cutResult.ok !== true) throw new Error("Cut request failed");
        applyActionResponse(cutResult, false);
      }}
    }} catch (e) {{
      alert(copied ? "Text was copied, but cutting it may not have completed." : "Could not copy text. Please try again.");
    }} finally {{
      actInFlight = false;
      drainActQueue();
    }}
  }}

  function modMask(ev) {{
    return (ev.altKey ? 1 : 0) | (ev.ctrlKey ? 2 : 0) | (ev.metaKey ? 4 : 0) | (ev.shiftKey ? 8 : 0);
  }}

  function buttonBit(b) {{
    return (b === 2) ? 2 : ((b === 1) ? 4 : 1);
  }}

  function normMouseButton(ev, isUp) {{
    if (typeof ev.which === "number" && ev.which > 0) {{
      var wb = (ev.which === 2) ? 1 : ((ev.which === 3) ? 2 : 0);
      if (!isUp) lastBtn = wb;
      return wb;
    }}
    if (typeof ev.button === "number") {{
      if (window.addEventListener) {{
        if (!isUp) lastBtn = ev.button;
        return ev.button;
      }}
      if (isUp && ev.button === 0) return lastBtn;
      var ib = (ev.button & 1) ? 0 : ((ev.button & 2) ? 2 : ((ev.button & 4) ? 1 : 0));
      if (!isUp) lastBtn = ib;
      return ib;
    }}
    return isUp ? lastBtn : 0;
  }}

  function evCoords(ev) {{
    var cx = (typeof ev.clientX === "number") ? ev.clientX : lastX;
    var cy = (typeof ev.clientY === "number") ? ev.clientY : lastY;
    var front = imgs[frontIdx];
    if (front && front.getBoundingClientRect) {{
      var r = front.getBoundingClientRect();
      var rw = r.right - r.left;
      var rh = r.bottom - r.top;
      cx = cx - r.left;
      cy = cy - r.top;
      var nw = front.naturalWidth || curW;
      var nh = front.naturalHeight || curH;
      if (rw > 0 && nw > 0) cx = cx * nw / rw;
      if (rh > 0 && nh > 0) cy = cy * nh / rh;
    }}
    lastX = Math.round(cx);
    lastY = Math.round(cy);
    return "&x=" + lastX + "&y=" + lastY;
  }}

  // Like Browservice's legacy client, listen on the document so IE6 keeps
  // delivering the drag sequence even when the alternating frame image changes.
  document.onmousedown = function(ev) {{
    ev = ev || window.event;
    if (stage.focus) stage.focus();
    var b = normMouseButton(ev, false);
    pressedButtons |= buttonBit(b);
    var btns = pressedButtons;
    enqueueAct("&op=mousedown" + evCoords(ev) + "&b=" + b + "&btns=" + btns + "&cc=" + (ev.detail || 1) + "&m=" + modMask(ev), "");
    if (ev.preventDefault) ev.preventDefault();
    ev.returnValue = false;
    return false;
  }};

  document.onmouseup = function(ev) {{
    ev = ev || window.event;
    var b = normMouseButton(ev, true);
    pressedButtons &= ~buttonBit(b);
    enqueueAct("&op=mouseup" + evCoords(ev) + "&b=" + b + "&btns=0&cc=" + (ev.detail || 1) + "&m=" + modMask(ev), "");
    if (ev.preventDefault) ev.preventDefault();
    ev.returnValue = false;
    return false;
  }};

  stage.oncontextmenu = function(ev) {{
    ev = ev || window.event;
    if (ev && ev.preventDefault) ev.preventDefault();
    ev.returnValue = false;
    return false;
  }};
  // Match Browservice's legacy document-wide drag cancellation for IE6.
  document.ondragstart = function() {{ return false; }};

  var moveTimer = null;
  var latestMoveEv = null;
  document.onmousemove = function(ev) {{
    ev = ev || window.event;
    // IE6 lacks MouseEvent.buttons; retain the pressed mask from down/up events so
    // the remote browser continues a drag selection while the pointer moves.
    var btns = (typeof ev.buttons === "number") ? ev.buttons : pressedButtons;
    latestMoveEv = "&op=move" + evCoords(ev) + "&btns=" + btns + "&m=" + modMask(ev);
    if (!moveTimer) {{
      moveTimer = setTimeout(function() {{
        moveTimer = null;
        if (latestMoveEv) {{
          var q = latestMoveEv;
          latestMoveEv = null;
          enqueueAct(q, "move");
        }}
      }}, 32);
    }}
  }};

  var wheelDX = 0, wheelDY = 0, wheelMods = 0, wheelTimer = null;
  function handleWheel(ev) {{
    ev = ev || window.event;
    var dx = 0, dy = 0;
    if (typeof ev.deltaY === "number") {{
      dx = ev.deltaX || 0;
      dy = ev.deltaY || 0;
      if (ev.deltaMode === 1) {{ dx *= 40; dy *= 40; }}
      else if (ev.deltaMode === 2) {{ dx *= 600; dy *= 600; }}
    }} else if (typeof ev.wheelDelta === "number") {{
      dy = -ev.wheelDelta;
    }} else if (typeof ev.detail === "number") {{
      dy = ev.detail * 40;
    }}
    evCoords(ev);
    wheelDX += dx;
    wheelDY += dy;
    wheelMods = modMask(ev);
    if (!wheelTimer) {{
      wheelTimer = setTimeout(function() {{
        wheelTimer = null;
        var sx = Math.round(wheelDX), sy = Math.round(wheelDY);
        wheelDX = 0; wheelDY = 0;
        if (sx !== 0 || sy !== 0) {{
          enqueueAct("&op=wheel&x=" + lastX + "&y=" + lastY + "&dx=" + sx + "&dy=" + sy + "&m=" + wheelMods, "wheel");
        }}
      }}, 16);
    }}
    if (ev.preventDefault) ev.preventDefault();
    ev.returnValue = false;
    return false;
  }}

  if (window.addEventListener) {{
    window.addEventListener("wheel", handleWheel, {{ passive: false }});
    window.addEventListener("DOMMouseScroll", handleWheel, false);
  }}
  window.onmousewheel = document.onmousewheel = handleWheel;

  function shouldLetBrowserHandle(ev, k) {{
    if (k === "F5" || k === "F11" || k === "F12") return true;
    if ((ev.ctrlKey || ev.metaKey) && (k === "r" || k === "R" || k === "l" || k === "L" || k === "t" || k === "T" || k === "w" || k === "W" || k === "n" || k === "N")) return true;
    if (ev.altKey && (k === "ArrowLeft" || k === "ArrowRight" || k === "Left" || k === "Right")) return true;
    return false;
  }}

  function keyNameFromEvent(ev) {{
    if (ev.key && ev.key !== "Unidentified") return ev.key;
    var kc = ev.keyCode || ev.which || 0;
    switch (kc) {{
      case 8: return "Backspace";
      case 9: return "Tab";
      case 13: return "Enter";
      case 27: return "Escape";
      case 32: return " ";
      case 33: return "PageUp";
      case 34: return "PageDown";
      case 35: return "End";
      case 36: return "Home";
      case 37: return "ArrowLeft";
      case 38: return "ArrowUp";
      case 39: return "ArrowRight";
      case 40: return "ArrowDown";
      case 45: return "Insert";
      case 46: return "Delete";
      default:
        if (kc >= 48 && kc <= 90) {{
          var ch = String.fromCharCode(kc);
          return ev.shiftKey ? ch.toUpperCase() : ch.toLowerCase();
        }}
        return "";
    }}
  }}

  function isClipboardShortcut(ev, k) {{
    var ctrl = !!(ev.ctrlKey || ev.metaKey);
    return (ctrl && (k === "c" || k === "C" || k === "x" || k === "X" || k === "v" || k === "V" || k === "Insert" || k === "Ins")) ||
      (ev.shiftKey && (k === "Insert" || k === "Ins"));
  }}

  function clipboardShortcut(ev, k) {{
    var ctrl = !!(ev.ctrlKey || ev.metaKey);
    if (ctrl && (k === "c" || k === "C")) {{
      if (bvLegacyClipboard) legacyClipboardShortcut(false); else enqueueAct("&op=copy", "");
      return true;
    }}
    if (ctrl && (k === "x" || k === "X")) {{
      if (bvLegacyClipboard) legacyClipboardShortcut(true); else enqueueAct("&op=cut", "");
      return true;
    }}
    if ((ctrl && (k === "v" || k === "V")) || (ev.shiftKey && (k === "Insert" || k === "Ins"))) {{
      var pasted = readClientClipboard();
      if (pasted) enqueueAct("&op=text&t=" + bvEncode(pasted), "");
      return true;
    }}
    if (ctrl && (k === "Insert" || k === "Ins")) {{
      if (bvLegacyClipboard) legacyClipboardShortcut(false); else enqueueAct("&op=copy", "");
      return true;
    }}
    return false;
  }}

  // Gecko restricts scripted clipboard access. Prepare a real selection
  // before the default key action, then observe what the browser actually did.
  var nativeBoxOp = "";
  var nativeBoxTimer = null;
  function finishNativeClipboard() {{
    if (!nativeBoxOp) return;
    var op = nativeBoxOp, text = clipboardBox.value;
    nativeBoxOp = "";
    clearTimeout(nativeBoxTimer);
    clipboardBox.value = "";
    if (stage.focus) stage.focus();
    if (op === "paste" && text) enqueueAct("&op=text&t=" + bvEncode(text), "");
    // A denied/cancelled cut leaves the selection intact.
    if (op === "cut" && text === "") enqueueAct("&op=cut", "");
  }}

  function nativeClipboardShortcut(ev, k) {{
    finishNativeClipboard();
    var insert = k === "Insert" || k === "Ins";
    var paste = k === "v" || k === "V" || (insert && ev.shiftKey);
    var cut = k === "x" || k === "X";
    var text = "";
    if (!paste) {{
      // The selection must exist before keydown returns. Never overtake
      // queued mouse or keyboard input that may change the remote selection.
      if (actInFlight || actQueue.length || navigating) {{
        alert("The page is still processing input. Please try copying again.");
        return preventHandled(ev);
      }}
      try {{
        var d = bvDims(), x = makeXhr();
        x.open("GET", bvActBase + "&w=" + d.w + "&h=" + d.h + "&op=copy&_t=" + (++reqSeq), false);
        x.send(null);
        var o = parseActionResponse(x);
        applyActionResponse(o, false);
        if (navigating || !o || !o.ok || typeof o.clip !== "string" || !o.clip) return preventHandled(ev);
        text = o.clip;
      }} catch (e) {{
        alert("Could not copy text. Please try again.");
        return preventHandled(ev);
      }}
    }}
    clipboardBox.value = text;
    clipboardBox.focus();
    clipboardBox.select();
    nativeBoxOp = paste ? "paste" : (cut ? "cut" : "copy");
    nativeBoxTimer = setTimeout(finishNativeClipboard, 50);
    return true;
  }}

  function isPrintableKey(k) {{ return !!k && k.length === 1; }}
  function preventHandled(ev) {{
    if (ev.preventDefault) ev.preventDefault();
    ev.returnValue = false;
    return false;
  }}

  document.onkeydown = function(ev) {{
    ev = ev || window.event;
    var k = keyNameFromEvent(ev);
    if (!k || k === "Shift" || k === "Control" || k === "Alt" || k === "Meta") return true;
    if (clipboardBox && !window.clipboardData && window.XMLHttpRequest && isClipboardShortcut(ev, k))
      return nativeClipboardShortcut(ev, k);
    if (clipboardShortcut(ev, k)) return preventHandled(ev);
    if (shouldLetBrowserHandle(ev, k)) return true;
    var altGr = !!(ev.ctrlKey && ev.altKey && !ev.metaKey);
    if (altGr && isPrintableKey(k)) return true;
    if (isPrintableKey(k) && !ev.ctrlKey && !ev.metaKey && !ev.altKey) return true;
    var vk = ev.keyCode || ev.which || 0;
    enqueueAct("&op=keydown&k=" + bvEncode(k) + "&vk=" + vk + "&m=" + modMask(ev), "");
    return preventHandled(ev);
  }};

  document.onkeyup = function(ev) {{
    ev = ev || window.event;
    var k = keyNameFromEvent(ev);
    if (!k || k === "Shift" || k === "Control" || k === "Alt" || k === "Meta") return true;
    if (nativeBoxOp && isClipboardShortcut(ev, k)) finishNativeClipboard();
    if (isClipboardShortcut(ev, k) || shouldLetBrowserHandle(ev, k)) return true;
    var altGr = !!(ev.ctrlKey && ev.altKey && !ev.metaKey);
    if (altGr && isPrintableKey(k)) return true;
    if (isPrintableKey(k) && !ev.ctrlKey && !ev.metaKey && !ev.altKey) return true;
    var vk = ev.keyCode || ev.which || 0;
    enqueueAct("&op=keyup&k=" + bvEncode(k) + "&vk=" + vk + "&m=" + modMask(ev), "");
    return preventHandled(ev);
  }};

  document.onkeypress = function(ev) {{
    ev = ev || window.event;
    if (ev.ctrlKey && !ev.altKey || ev.metaKey || (ev.altKey && !ev.ctrlKey)) return true;
    var code = ev.charCode || ev.which || ev.keyCode || 0;
    if (code < 32 || code === 127) return true;
    var ch = String.fromCharCode(code);
    enqueueAct("&op=char&c=" + bvEncode(ch) + "&m=" + modMask(ev), "");
    return preventHandled(ev);
  }};

  if (clipboardBox) clipboardBox.oninput = finishNativeClipboard;
  document.onpaste = function(ev) {{
    if (nativeBoxOp === "paste") return true;
    if (ev && ev.clipboardData && ev.clipboardData.getData) {{
      var text = ev.clipboardData.getData("text/plain");
      if (text) enqueueAct("&op=text&t=" + bvEncode(text), "");
      return preventHandled(ev);
    }}
    var pasted = readClientClipboard();
    if (pasted) enqueueAct("&op=text&t=" + bvEncode(pasted), "");
    return preventHandled(ev || window.event);
  }};

  var resizeTimer = null;
  window.onresize = function() {{
    if (resizeTimer) clearTimeout(resizeTimer);
    resizeTimer = setTimeout(function() {{
      forceImmediate = true;
      enqueueAct("&op=poll", "poll");
      if (!loading) pumpFrames();
    }}, 80);
  }};

  setInterval(function() {{
    if (!navigating && actQueue.length === 0 && !actInFlight) {{
      enqueueAct("&op=poll", "poll");
    }}
  }}, 800);

  if (stage && stage.focus) stage.focus();
  pumpFrames();
}})();
//-->
</script>
</body>
</html>
"#
    )
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

// ============================================================================
// Pure-Async Persistent CDP WebSocket Client (Loopback TCP)
// ============================================================================

struct CdpSocket {
    stream: BufReader<TcpStream>,
}

impl CdpSocket {
    async fn connect(ws_url: &str) -> Result<Self> {
        let parsed = url::Url::parse(ws_url)?;
        let host = parsed.host_str().unwrap_or("127.0.0.1");
        let port = parsed.port().unwrap_or(9222);
        let path = parsed.path();

        let tcp = TcpStream::connect((host, port)).await?;
        let _ = tcp.set_nodelay(true);
        let mut stream = BufReader::with_capacity(65536, tcp);

        let mut raw_key = [0u8; 16];
        for (i, b) in raw_key.iter_mut().enumerate() {
            *b = (0x5A ^ (i as u8).wrapping_mul(19)) as u8;
        }
        let sec_key = base64::engine::general_purpose::STANDARD.encode(raw_key);

        let handshake = format!(
            "GET {path} HTTP/1.1\r\n\
             Host: {host}:{port}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: {sec_key}\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n"
        );
        stream.get_mut().write_all(handshake.as_bytes()).await?;

        let mut hdr = Vec::with_capacity(256);
        loop {
            let b = stream.read_u8().await?;
            hdr.push(b);
            if hdr.ends_with(b"\r\n\r\n") {
                break;
            }
            if hdr.len() > 16384 {
                return Err(anyhow!("CDP WebSocket handshake header overflow"));
            }
        }
        let status_line = String::from_utf8_lossy(&hdr);
        if !status_line.starts_with("HTTP/1.1 101") {
            return Err(anyhow!(
                "CDP WebSocket upgrade rejected: {}",
                status_line.lines().next().unwrap_or("")
            ));
        }

        Ok(Self { stream })
    }

    async fn send_command(
        &mut self,
        id: u64,
        method: &str,
        params: serde_json::Value,
    ) -> Result<()> {
        let payload = serde_json::json!({
            "id": id,
            "method": method,
            "params": params,
        })
        .to_string();
        self.write_text_frame(payload.as_bytes()).await
    }

    async fn write_text_frame(&mut self, data: &[u8]) -> Result<()> {
        self.write_frame_raw(0x81, data).await
    }

    async fn write_frame_raw(&mut self, first_byte: u8, data: &[u8]) -> Result<()> {
        let mask_key: [u8; 4] = [0x37, 0xFA, 0x21, 0x3D];
        let mut frame = Vec::with_capacity(14 + data.len());
        frame.push(first_byte);
        let len = data.len();
        if len < 126 {
            frame.push(0x80 | (len as u8));
        } else if len <= 65535 {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(len as u16).to_be_bytes());
        } else {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(len as u64).to_be_bytes());
        }
        frame.extend_from_slice(&mask_key);
        for (i, b) in data.iter().enumerate() {
            frame.push(b ^ mask_key[i & 3]);
        }
        self.stream.get_mut().write_all(&frame).await?;
        Ok(())
    }

    async fn read_frame(&mut self) -> Result<Vec<u8>> {
        let mut message = Vec::new();
        loop {
            let mut h2 = [0u8; 2];
            self.stream.read_exact(&mut h2).await?;
            let fin = (h2[0] & 0x80) != 0;
            let opcode = h2[0] & 0x0F;
            let masked = (h2[1] & 0x80) != 0;
            let mut len = (h2[1] & 0x7F) as usize;
            if len == 126 {
                let mut b = [0u8; 2];
                self.stream.read_exact(&mut b).await?;
                len = u16::from_be_bytes(b) as usize;
            } else if len == 127 {
                let mut b = [0u8; 8];
                self.stream.read_exact(&mut b).await?;
                len = u64::from_be_bytes(b) as usize;
            }
            let mut mask = [0u8; 4];
            if masked {
                self.stream.read_exact(&mut mask).await?;
            }
            let mut payload = vec![0u8; len];
            self.stream.read_exact(&mut payload).await?;
            if masked {
                for (i, b) in payload.iter_mut().enumerate() {
                    *b ^= mask[i & 3];
                }
            }

            match opcode {
                0x8 => return Err(anyhow!("CDP WebSocket closed")),
                0x9 => {
                    let _ = self.write_frame_raw(0x8A, &payload).await;
                    continue;
                }
                0xA => continue,
                0x1 | 0x2 | 0x0 => {
                    message.extend_from_slice(&payload);
                    if fin {
                        return Ok(message);
                    }
                }
                _ => {
                    if fin {
                        return Ok(Vec::new());
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_browservice_adblock_extension_discovery() {
        let root = std::env::temp_dir().join(format!(
            "retroweb-adblock-discovery-{}-{}",
            std::process::id(),
            SLOT_SEQ.fetch_add(1, Ordering::Relaxed),
        ));
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let _cleanup = Cleanup(root.clone());
        let dir = root.join("adblock with spaces");
        assert!(find_adblock_extension(&dir).unwrap().is_none());
        seed_adblock_readme(&dir).unwrap();
        assert!(std::fs::read_to_string(dir.join("README.txt")).unwrap().contains("manifest.json"));
        assert!(find_adblock_extension(&dir).unwrap().is_none());
        std::fs::write(dir.join("README.txt"), b"operator notes").unwrap();
        seed_adblock_readme(&dir).unwrap();
        assert_eq!(std::fs::read(dir.join("README.txt")).unwrap(), b"operator notes");
        // Preserve and tolerate instructions from the earlier patch.
        std::fs::write(dir.join("README.md"), b"previous instructions").unwrap();
        assert!(find_adblock_extension(&dir).unwrap().is_none());
        std::fs::write(dir.join("manifest.json"), b"invalid").unwrap();
        assert!(find_adblock_extension(&dir).is_err());
        std::fs::write(dir.join("manifest.json"), br#"{"manifest_version":3}"#).unwrap();
        assert_eq!(find_adblock_extension(&dir).unwrap(), Some(std::fs::canonicalize(&dir).unwrap()));
        std::fs::remove_file(dir.join("manifest.json")).unwrap();
        std::fs::write(dir.join("blocker.crx"), b"not unpacked").unwrap();
        assert!(find_adblock_extension(&dir).is_err());
    }

    #[test]
    fn test_webview2_default_context_menus_are_disabled() {
        assert!(WV2_HOST_CS.contains("Guid(\"E562E4F0-D7FA-43AC-8D71-C05150499F00\")"));
        assert!(WV2_HOST_CS.contains("settings.put_AreDefaultContextMenusEnabled(0)"));
    }

    #[test]
    fn test_legacy_popup_uses_iframe_bridge_and_blank_target() {
        let html = render_browservice_client_html("https://example.com/", "Example", None, 88, "");
        assert!(html.contains("frame.contentWindow.document"));
        assert!(html.contains("parent.__bvPopupAttemptResult"));
        assert!(html.contains("window.onload=function(){var w=window.open("));
        assert!(html.contains("popupDoc.write(\"<html><head><script type='text/javascript'>\""));
        assert!(html.contains("window.open(item.url, \"_blank\")"));
    }

    #[test]
    fn test_mouse_move_reports_active_button_for_drag_selection() {
        assert_eq!(mouse_move_button_name(0), "none");
        assert_eq!(mouse_move_button_name(1), "left");
        assert_eq!(mouse_move_button_name(2), "right");
        assert_eq!(mouse_move_button_name(4), "middle");
        assert_eq!(mouse_move_button_name(3), "left");
    }

    #[test]
    fn test_embedded_viewport_dimensions_are_not_clamped_to_a_desktop() {
        let mut params = HashMap::new();
        assert_eq!(viewport_dimensions(&params), (1024, 768));
        for (w, h) in [(468, 60), (728, 90), (125, 125), (1, 1), (1024, 768)] {
            params.insert("w".into(), w.to_string());
            params.insert("h".into(), h.to_string());
            assert_eq!(viewport_dimensions(&params), (w, h));
        }
        params.insert("w".into(), "9999".into());
        params.insert("h".into(), "0".into());
        assert_eq!(viewport_dimensions(&params), (3840, 1));
        for html in [
            render_browservice_client_html("https://example.com/", "Example", None, 88, ""),
            render_browservice_win98_client_html("https://example.com/", "Example", None, 88, ""),
            render_browservice_win311_client_html("https://example.com/", "Example", None, 88, "", false),
            render_browservice_win311_client_html("https://example.com/", "Example", None, 88, "", true),
        ] {
            assert!(html.contains("frame && frame.clientWidth"));
            assert!(html.contains("stage.clientHeight || stage.offsetHeight"));
            assert!(!html.contains("if (h < 240)"));
            assert!(!html.contains("if (w < 320)"));
        }
    }

    #[test]
    fn test_frame_images_cancel_native_ie_drag() {
        let html = render_browservice_client_html("https://example.com/", "Example", None, 88, "");
        assert_eq!(html.matches("ondragstart=\"return false;\"").count(), 2);
    }

    #[test]
    fn test_legacy_mouse_moves_preserve_drag_button_state() {
        let html = render_browservice_client_html("https://example.com/", "Example", None, 88, "");
        assert!(html.contains("var pressedButtons = 0;"));
        assert!(html.contains("pressedButtons |= buttonBit(b);"));
        assert!(html.contains("pressedButtons &= ~buttonBit(b);"));
        assert!(html.contains("typeof ev.buttons === \"number\") ? ev.buttons : pressedButtons"));
        assert!(html.contains("document.onmousedown = function(ev)"));
        assert!(html.contains("document.onmouseup = function(ev)"));
        assert!(html.contains("document.onmousemove = function(ev)"));
        assert!(html.contains("document.ondragstart = function() { return false; }"));
    }

    #[test]
    fn test_guest_browser_capability() {
        assert!(is_guest_browser_capable(Some(
            "Mozilla/4.0 (compatible; MSIE 5.5; Windows 98)"
        )));
        assert!(is_guest_browser_capable(Some(
            "Mozilla/4.0 (compatible; MSIE 6.0; Windows NT 5.1)"
        )));
        assert!(is_guest_browser_capable(Some(
            "Mozilla/4.78 [en] (Win98; U)"
        )));
        assert!(is_guest_browser_capable(Some(
            "Mozilla/5.0 (Windows; U; Win98; en-US; rv:1.8.1) Gecko/20061010 Firefox/2.0"
        )));
        assert!(!is_guest_browser_capable(Some(
            "NCSA_Mosaic/2.0 (Windows 3.1)"
        )));
        assert!(!is_guest_browser_capable(Some("Lynx/2.8.4rel.1")));
        assert!(!is_guest_browser_capable(Some("curl/8.5.0")));
    }

    #[test]
    fn test_key_mapping_for_shifted_and_special_keys() {
        let (key, code, text, vk) = map_browser_key("A", 65, 8);
        assert_eq!(
            (key.as_str(), code.as_str(), text.as_str(), vk),
            ("A", "KeyA", "A", 65)
        );
        let (key, code, text, vk) = map_browser_key("!", 49, 8);
        assert_eq!(
            (key.as_str(), code.as_str(), text.as_str(), vk),
            ("!", "", "!", 49)
        );
        let (key, code, text, vk) = map_browser_key("Enter", 13, 8);
        assert_eq!(
            (key.as_str(), code.as_str(), text.as_str(), vk),
            ("Enter", "Enter", "\r", 13)
        );
    }

    #[test]
    fn test_win98_jscript_variant_and_safe_substitution() {
        assert!(needs_win98_jscript_client(Some("Mozilla/4.0 (compatible; MSIE 5.0; Windows 98)")));
        assert!(needs_win98_jscript_client(Some("Mozilla/4.0 (compatible; MSIE 5.01; Win98)")));
        assert!(!needs_win98_jscript_client(Some("Mozilla/4.0 (compatible; MSIE 5.01; Windows NT 5.0)")));
        assert!(!needs_win98_jscript_client(Some("Mozilla/4.0 (compatible; MSIE 5.5; Windows 98)")));
        assert!(!needs_win98_jscript_client(None));
        let html = render_browservice_win98_client_html("https://example.com/", "Example", Some("</script><script>alert(1)</script>"), 88, "");
        assert!(html.contains("Windows 98 IE 5.0 client"));
        assert!(html.contains("\\u003c/script\\u003e"));
        assert!(!html.contains("</script><script>alert(1)</script>"));
        assert!(!html.contains("__BV_PRESET_WID__"));
        assert!(!html.contains("__BV_FRAME_BASE__"));
        assert!(!html.contains("__BV_ACT_BASE__"));
    }

    #[test]
    fn test_win311_ie5_variant_isolated_and_safe() {
        for ua in ["Mozilla/4.0 (compatible; MSIE 5.0; Windows 3.1)",
                   "Mozilla/4.0 (compatible; MSIE 5.01; Windows 3.11)",
                   "Mozilla/4.0 (compatible; MSIE 5.0; Win16)",
                   "Mozilla/4.0 (compatible; MSIE 5.01; Win 3.11)"] {
            assert!(needs_win311_jscript_client(Some(ua)), "{ua}");
        }
        for ua in ["Mozilla/4.0 (compatible; MSIE 5.0; Windows 98)",
                   "Mozilla/4.0 (compatible; MSIE 5.01; Windows NT 5.0)",
                   "Mozilla/4.0 (compatible; MSIE 5.5; Windows 98)",
                   "Mozilla/2.0 (compatible; MSIE 3.0; Windows 3.1)"] {
            assert!(!needs_win311_jscript_client(Some(ua)), "{ua}");
        }
        let html=render_browservice_win311_client_html("https://example.com/", "Example", Some("</script><script>alert(1)</script>"),88,"",false);
        assert!(html.contains("Windows 3.11 IE 5.0 client"));
        assert!(html.contains("document.all[id]"));
        assert!(!html.contains("document.getElementById("));
        assert!(html.contains("id=\"bvaction\""));
        assert!(html.contains("/__bv__/act-frame?"));
        assert!(html.contains("function bvWin311ActionDone("));
        for timer in ["setTimeout(\"pumpFrames()\", 16)", "setTimeout(\"bvFlushMove()\", 32)",
                      "setTimeout(\"bvFlushWheel()\", 16)", "setTimeout(\"bvFinishResize()\", 80)",
                      "setInterval(\"bvPoll()\", 800)"] {
            assert!(html.contains(timer), "missing Win16 string timer: {timer}");
        }
        assert!(html.contains("\\u003c/script\\u003e"));
        assert!(!html.contains("</script><script>alert(1)</script>"));
        let ppp=render_browservice_win311_client_html("https://example.com/", "Example",None,88,"",true);
        assert!(ppp.contains("function bvPppManifest("));
        assert!(ppp.contains("bvPppInterrupt(qs)"));
        assert!(ppp.contains("id=\"bvpatch\""));
        assert!(!html.contains("function bvPppManifest("), "LAN shell must not change");
        let win98=render_browservice_win98_client_html("https://example.com/", "Example",None,88,"");
        assert!(win98.contains("document.getElementById(\"bvstage\")"));
        assert!(!win98.contains("function bvElement("));
    }

    #[test]
    fn test_win311_action_frame_reply_escapes_untrusted_data() {
        let payload = serde_json::json!({"ok":true,"title":"</script><script>alert(1)</script>&\u{2028}"});
        let wrapped = win311_action_frame_response(HttpResponse::json(&payload), 123);
        let body = String::from_utf8(wrapped.body).unwrap();
        assert!(body.contains("parent.bvWin311ActionDone(123,"));
        assert_eq!(body.matches("</script>").count(), 1);
        assert!(body.contains("\\u003c/script\\u003e"));
        assert!(body.contains("\\u0026\\u2028"));
        assert!(wrapped.extra_headers.iter().any(|(k,v)| k.eq_ignore_ascii_case("cache-control") && v.contains("no-store")));
        let failed = win311_action_frame_response(HttpResponse::error_json(502, "Bad Gateway", "failure"), 7);
        assert!(String::from_utf8(failed.body).unwrap().contains("parent.bvWin311ActionDone(7, null)"));
    }

    #[test]
    fn test_download_filename_sanitizing() {
        assert_eq!(
            sanitize_download_filename("../../private\\\\story.json"),
            "story.json"
        );
        assert_eq!(sanitize_download_filename(".."), "download");
        assert_eq!(sanitize_download_filename("my:file?.zip"), "myfile.zip");
    }

    #[test]
    fn ppp_waits_for_matching_baseline() {
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut jpeg)
            .encode_image(&image::RgbImage::new(640, 350)).unwrap();
        assert!(!jpeg_matches_viewport(&jpeg, 640, 480));
        assert!(jpeg_matches_viewport(&jpeg, 640, 350));
        assert!(!jpeg_matches_viewport(&[], 640, 350));
    }

    #[test]
    fn test_viewport_screenshot_capture_omits_clip() {
        let params = viewport_screenshot_params();
        assert_eq!(params["format"], "jpeg");
        assert_eq!(params["quality"], 82);
        assert!(params.get("clip").is_none());
    }

    #[test]
    fn test_popup_target_can_match_window_open_hint_without_opener_id() {
        assert!(is_popup_target_candidate("page", "", "parent-1", true));
        assert!(is_popup_target_candidate(
            "page", "parent-1", "parent-1", false
        ));
        assert!(!is_popup_target_candidate(
            "page", "other-1", "parent-1", false
        ));
        assert!(!is_popup_target_candidate(
            "browser_ui",
            "",
            "parent-1",
            true
        ));
    }

    #[test]
    fn test_extract_bv_pop_param() {
        assert_eq!(
            extract_bv_pop_param("/login?foo=1&__bv_pop=pop_42&bar=2"),
            ("/login?foo=1&bar=2".to_string(), Some("pop_42".to_string()))
        );
        assert_eq!(
            extract_bv_pop_param("/?__bv_pop=pop_7"),
            ("/".to_string(), Some("pop_7".to_string()))
        );
        assert_eq!(
            extract_bv_pop_param("/index.html"),
            ("/index.html".to_string(), None)
        );
    }
}
