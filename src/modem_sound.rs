//! Host-side playback of the user-supplied dial-up recording.
//! Playback is synchronous from the modem's point of view: CONNECT is sent only
//! after a player reports completion. Missing audio hardware/player is nonfatal.
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

static DIAL_WAV: &[u8] = include_bytes!("../assets/dialup.wav");

/// Return false if the modem service was stopped while dialing.
pub fn play_dial_sound(enabled: &AtomicBool, stop: &AtomicBool) -> bool {
    if stop.load(Ordering::Acquire) { return false; }
    if !enabled.load(Ordering::Acquire) { return true; }
    tracing::info!("playing dial-up sound on the RetroWeb host before CONNECT");
    let outcome = play_on_host(enabled, stop);
    if let Err(ref error) = outcome {
        tracing::warn!(%error, "dial-up sound unavailable; continuing without audio");
    }
    !stop.load(Ordering::Acquire)
}

fn cancelled(enabled: &AtomicBool, stop: &AtomicBool) -> bool {
    stop.load(Ordering::Acquire) || !enabled.load(Ordering::Acquire)
}

fn play_on_host(enabled: &AtomicBool, stop: &AtomicBool) -> Result<(), String> {
    #[cfg(any(windows, all(feature = "ape", target_os = "linux")))]
    if crate::ape_net::is_windows_host() { return windows_playback(enabled, stop); }
    #[cfg(not(windows))]
    { unix_playback(enabled, stop) }
    #[cfg(windows)]
    { Err("Windows audio backend unavailable".into()) }
}

#[cfg(not(windows))]
fn unix_playback(enabled: &AtomicBool, stop: &AtomicBool) -> Result<(), String> {
    use std::io::Write;
    use std::process::{Command, Stdio};
    struct TempAudio(std::path::PathBuf);
    impl Drop for TempAudio { fn drop(&mut self) { let _ = std::fs::remove_file(&self.0); } }
    let path = std::env::temp_dir().join(format!("retroweb-dial-{}-{}.wav", std::process::id(),
        std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos()));
    let mut file = std::fs::OpenOptions::new().write(true).create_new(true).open(&path)
        .map_err(|e| format!("cannot create temporary audio: {e}"))?;
    let temporary = TempAudio(path);
    file.write_all(DIAL_WAV).map_err(|e| format!("cannot write temporary audio: {e}"))?;
    drop(file);
    let host = crate::ape_net::host_os_label().to_ascii_lowercase();
    let players: &[(&str, &[&str])] = if host.contains("macos") || host.contains("xnu") {
        &[("afplay", &[])]
    } else {
        &[("pw-play", &[]), ("paplay", &[]), ("aplay", &["-q"]), ("aucat", &["-i"])]
    };
    for (program, args) in players {
        if cancelled(enabled, stop) { return Ok(()); }
        let mut child = match Command::new(program).args(*args).arg(&temporary.0)
            .stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() {
            Ok(child) => child,
            Err(_) => continue,
        };
        let started = Instant::now();
        loop {
            if cancelled(enabled, stop) {
                let _ = child.kill(); let _ = child.wait(); return Ok(());
            }
            match child.try_wait() {
                Ok(Some(status)) if status.success() => return Ok(()),
                Ok(Some(_)) => break,
                Ok(None) => {},
                Err(error) => { let _ = child.kill(); let _ = child.wait(); tracing::debug!(%error, "audio player failed"); break; }
            }
            // Do not trap the modem indefinitely if an audio server or player hangs.
            if started.elapsed() > Duration::from_secs(50) {
                let _ = child.kill(); let _ = child.wait(); break;
            }
            std::thread::park_timeout(Duration::from_millis(25));
        }
    }
    Err("no working host audio player (install pw-play, paplay, aplay, or afplay and configure an audio device)".into())
}

#[cfg(any(windows, all(feature = "ape", target_os = "linux")))]
fn windows_playback(enabled: &AtomicBool, stop: &AtomicBool) -> Result<(), String> {
    use std::ffi::c_void;
    #[cfg(all(feature = "ape", target_os = "linux", target_arch = "x86_64"))]
    type PlaySound = unsafe extern "win64" fn(*const u8, *mut c_void, u32) -> i32;
    #[cfg(windows)]
    type PlaySound = unsafe extern "system" fn(*const u8, *mut c_void, u32) -> i32;
    #[cfg(all(feature = "ape", target_os = "linux", not(target_arch = "x86_64")))]
    type PlaySound = unsafe extern "C" fn(*const u8, *mut c_void, u32) -> i32;
    #[cfg(all(feature = "ape", target_os = "linux"))]
    let play: PlaySound = {
        unsafe extern "C" { fn LoadLibraryA(name: *const u8) -> *mut c_void; fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void; }
        let module = unsafe { LoadLibraryA(b"winmm.dll\0".as_ptr()) };
        if module.is_null() { return Err("cannot load winmm.dll".into()); }
        let symbol = unsafe { GetProcAddress(module, b"PlaySoundA\0".as_ptr()) };
        if symbol.is_null() { return Err("winmm.dll has no PlaySoundA".into()); }
        unsafe { std::mem::transmute::<*mut c_void, PlaySound>(symbol) }
    };
    #[cfg(windows)]
    let play: PlaySound = {
        #[link(name = "winmm")]
        unsafe extern "system" { fn PlaySoundA(sound: *const u8, module: *mut c_void, flags: u32) -> i32; }
        PlaySoundA
    };
    // PlaySound synchronous memory playback returns on actual completion. The
    // recording is static and remains valid for the entire worker lifetime.
    let (tx, rx) = std::sync::mpsc::channel();
    let worker = std::thread::Builder::new().name("retroweb-dial-sound".into()).spawn(move || {
        let result = unsafe { play(DIAL_WAV.as_ptr(), std::ptr::null_mut(), 0x0004 | 0x0002) };
        let _ = tx.send(result);
    }).map_err(|e| e.to_string())?;
    loop {
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(result) => { let _ = worker.join(); return if result != 0 { Ok(()) } else { Err("Windows audio playback failed".into()) }; }
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => { let _ = worker.join(); return Err("Windows audio worker stopped unexpectedly".into()); }
            Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
        }
        if cancelled(enabled, stop) {
            unsafe { play(std::ptr::null(), std::ptr::null_mut(), 0); }
            let _ = worker.join(); return Ok(());
        }
    }
}

// ==== live line monitor =============================================
//
// Streams the actual call audio to the host speakers: the far end's
// tones, ringback and the modem training sequence — the real line, not
// the canned recording. Missing audio hardware is nonfatal.

/// Streams live G.711 call audio to the host. Dropping it stops playback.
/// The modem speaker state a real Hayes modem latches from its serial port.
///
/// Windows' dial-up adapter property page has no host mixer control: when its
/// speaker slider is live the system sends the level to the modem as `ATL0`
/// -`ATL3`, and when it is greyed out the modem runs the speaker at full level.
/// `ATM0`-`ATM3` decides how long the speaker stays open.
#[derive(Debug)]
pub struct SpeakerSettings {
    volume: std::sync::atomic::AtomicU8,
    mode: std::sync::atomic::AtomicU8,
}

/// `0xFF` marks "the host never commanded this".
const UNSET: u8 = 0xFF;

impl Default for SpeakerSettings {
    fn default() -> Self {
        Self {
            volume: std::sync::atomic::AtomicU8::new(UNSET),
            mode: std::sync::atomic::AtomicU8::new(UNSET),
        }
    }
}

impl SpeakerSettings {
    /// Copy the full speaker state from the Hayes engine. Unset means factory
    /// default (including after ATZ / AT&F); a volume-only command keeps the
    /// engine's existing mode.
    pub fn latch(&self, volume: Option<u8>, mode: Option<u8>) {
        use std::sync::atomic::Ordering::Release;
        self.volume.store(volume.map_or(UNSET, |value| value.min(3)), Release);
        self.mode.store(mode.map_or(UNSET, |value| value.min(3)), Release);
    }

    /// Linear gain for the speaker. No `ATL` command means full volume, exactly
    /// like a modem whose slider the operating system cannot control.
    pub fn gain(&self) -> f32 {
        use std::sync::atomic::Ordering::Acquire;
        match self.volume.load(Acquire) {
            UNSET => 1.0,
            0 | 1 => 0.25,
            2 => 0.5,
            _ => 1.0,
        }
    }

    /// Whether the speaker should still be open once the link is `established`.
    pub fn audible(&self, established: bool) -> bool {
        use std::sync::atomic::Ordering::Acquire;
        let mode = self.mode.load(Acquire);
        crate::modem::speaker_mode_audible((mode != UNSET).then_some(mode), established)
    }

    /// The local dialpad is silent in M3, even though ringback and training
    /// remain audible. M0 also suppresses it.
    pub fn dialpad_audible(&self) -> bool {
        self.audible(false) && self.mode.load(Ordering::Acquire) != 3 && self.gain() > 0.0
    }
}

#[cfg(test)]
#[test]
fn hayes_speaker_modes_and_mute() {
    let speaker = SpeakerSettings::default();
    assert!(speaker.dialpad_audible());
    assert!(speaker.audible(false) && !speaker.audible(true));
    for (mode, dial, setup, connected) in [
        (0, false, false, false), (1, true, true, false),
        (2, true, true, true), (3, false, true, false),
    ] {
        speaker.latch(Some(3), Some(mode));
        assert_eq!(speaker.dialpad_audible(), dial);
        assert_eq!(speaker.audible(false), setup);
        assert_eq!(speaker.audible(true), connected);
    }
    for (level, gain) in [(0, 0.25), (1, 0.25), (2, 0.5), (3, 1.0)] {
        speaker.latch(Some(level), Some(1));
        assert_eq!(speaker.gain(), gain);
        assert!(speaker.dialpad_audible());
    }
    speaker.latch(Some(0), Some(0));
    assert!(!speaker.dialpad_audible() && !speaker.audible(false) && !speaker.audible(true));
    speaker.latch(None, None);
    assert_eq!(speaker.gain(), 1.0);
    assert!(speaker.dialpad_audible() && !speaker.audible(true));
}

pub struct LineMonitor {
    sink: Option<Box<dyn LineSink>>,
    gain: f32,
}

/// Writes the exact stream the speaker would have played into a WAV file.
///
/// Selected with `RETROWEB_MODEM_SPEAKER_WAV=/path/to.wav`. It exists so the
/// modem speaker can be verified on a machine with no audio device (a build
/// container, or a remote terminal) and so the gain and mixing rules can be
/// measured rather than listened for.
struct WavCapture {
    file: std::fs::File,
    bytes: usize,
}

impl WavCapture {
    fn create(path: &str) -> std::io::Result<WavCapture> {
        use std::io::Write;
        let mut file = std::fs::File::create(path)?;
        // 8 kHz mono 16-bit; the sizes are patched when the call ends.
        file.write_all(b"RIFF\0\0\0\0WAVEfmt ")?;
        file.write_all(&(16u32).to_le_bytes())?;
        file.write_all(&(1u16).to_le_bytes())?;
        file.write_all(&(1u16).to_le_bytes())?;
        file.write_all(&8000u32.to_le_bytes())?;
        file.write_all(&16000u32.to_le_bytes())?;
        file.write_all(&(2u16).to_le_bytes())?;
        file.write_all(&(16u16).to_le_bytes())?;
        file.write_all(b"data\0\0\0\0")?;
        Ok(WavCapture { file, bytes: 0 })
    }
}

impl LineSink for WavCapture {
    fn write(&mut self, pcm: &[u8]) {
        use std::io::Write;
        if self.file.write_all(pcm).is_ok() {
            self.bytes += pcm.len();
        }
    }
}

impl Drop for WavCapture {
    fn drop(&mut self) {
        use std::io::{Seek, SeekFrom, Write};
        if self.file.seek(SeekFrom::Start(4)).is_ok() {
            let _ = self.file.write_all(&(36 + self.bytes as u32).to_le_bytes());
        }
        if self.file.seek(SeekFrom::Start(40)).is_ok() {
            let _ = self.file.write_all(&(self.bytes as u32).to_le_bytes());
        }
        tracing::info!(path = "retroweb modem speaker capture", bytes = self.bytes, "the modem speaker was captured");
    }
}

trait LineSink {
    fn write(&mut self, pcm: &[u8]);
}

impl LineMonitor {
    /// Open the host's audio output at `gain` (from `ATL`). Returns None when
    /// no backend plays, exactly like the dial sound's "continue without audio"
    /// behaviour, but says so: a silent speaker is otherwise indistinguishable
    /// from a silent line.
    pub fn start(gain: f32) -> Option<LineMonitor> {
        tracing::info!(
            gain,
            host = crate::ape_net::host_os_label(),
            windows_host = crate::ape_net::is_windows_host(),
            "opening the modem speaker"
        );
        if let Ok(path) = std::env::var("RETROWEB_MODEM_SPEAKER_WAV") {
            match WavCapture::create(&path) {
                Ok(capture) => {
                    tracing::info!(%path, gain, "the modem speaker is being captured to a file");
                    return Some(LineMonitor {
                        sink: Some(Box::new(capture)),
                        gain,
                    });
                }
                Err(err) => tracing::warn!(%err, %path, "cannot write the modem speaker capture"),
            }
        }
        #[cfg(any(windows, all(feature = "ape", target_os = "linux")))]
        if crate::ape_net::is_windows_host() {
            return WinWaveOut::open().map(|win| LineMonitor {
                sink: Some(Box::new(win)),
                gain,
            });
        }
        #[cfg(not(windows))]
        {
            if let Some(sink) = unix_stream() {
                return Some(LineMonitor {
                    sink: Some(Box::new(sink)),
                    gain,
                });
            }
        }
        tracing::warn!("the modem speaker has no audio backend on this host");
        None
    }

    /// Play one G.711 frame (8 kHz mono) on the speakers.
    ///
    /// `received` is the far end and `transmitted` is what the local modem
    /// engine is sending. A real modem speaker mixes both, which is why the
    /// handshake is audible before the far end answers anything.
    pub fn push(&mut self, received: &[u8], transmitted: &[u8], alaw: bool) {
        let Some(sink) = self.sink.as_mut() else { return };
        if self.gain <= 0.0 {
            return;
        }
        let decode = |byte: u8| {
            if alaw {
                alaw_to_i16(byte)
            } else {
                ulaw_to_i16(byte)
            }
        };
        let mut pcm = Vec::with_capacity(received.len().max(transmitted.len()) * 2);
        for index in 0..received.len().max(transmitted.len()) {
            let rx = received.get(index).copied().map(decode).unwrap_or(0);
            let tx = transmitted.get(index).copied().map(decode).unwrap_or(0);
            let mixed = (rx as i32 + tx as i32).clamp(i16::MIN as i32, i16::MAX as i32);
            let scaled = (mixed as f32 * self.gain).clamp(i16::MIN as f32, i16::MAX as f32);
            pcm.extend_from_slice(&(scaled as i16).to_le_bytes());
        }
        sink.write(&pcm);
    }

    /// Re-apply the host's commanded level. Windows sends `ATL` whenever the
    /// dial-up adapter's speaker slider moves, and a real modem obeys that the
    /// instant it arrives, including mid-call, so the level cannot be frozen at
    /// the value it had when the dial started.
    pub fn set_gain(&mut self, gain: f32) {
        self.gain = gain;
    }

    /// Feed already-decoded 8 kHz mono PCM16 straight to the sink. Only the
    /// speaker test uses this; the call path always goes through push().
    pub fn play_pcm(&mut self, pcm: &[u8]) {
        if self.gain <= 0.0 { return; }
        if let Some(sink) = self.sink.as_mut() {
            let scaled: Vec<u8> = pcm.chunks_exact(2).flat_map(|b| ((i16::from_le_bytes([b[0], b[1]]) as f32 * self.gain).clamp(-32768.0, 32767.0) as i16).to_le_bytes()).collect();
            sink.write(&scaled);
        }
    }
}

/// `retroweb speaker-test`, or RETROWEB_SPEAKER_TEST=1: prove this process can
/// put sound on the host's own speakers without dialling anything, and name the
/// exact stage and MMRESULT wherever it said no. A silent call is otherwise
/// ambiguous between "not wired up", "host refused it", and "line was quiet".
pub fn self_test() {
    println!("host                : {}", crate::ape_net::host_os_label());
    println!(
        "is_windows_host     : {}",
        crate::ape_net::is_windows_host()
    );
    #[cfg(any(windows, all(feature = "ape", target_os = "linux")))]
    {
        println!("winmm calling conv  : {}", abi_name());
        if crate::ape_net::is_windows_host() {
            for spec in WaveFormatSpec::CANDIDATES {
                match WinWaveOut::open_format(spec) {
                    Ok(mut sink) => {
                        let ms = 300u32;
                        println!(
                            "  {:>14}   : OPEN, playing {} ms of 440 Hz",
                            spec.label(),
                            ms
                        );
                        // 8 kHz mono in, whatever the device wants out: this is
                        // the path the call uses, so the conversion is what the
                        // probe measures rather than a pre-made tone.
                        LineSink::write(&mut sink, &tone(8000, 1, ms));
                        std::thread::sleep(std::time::Duration::from_millis(450));
                        drop(sink);
                    }
                    Err(err) => println!(
                        "  {:>14}   : refused at {} (MMRESULT {})",
                        spec.label(),
                        err.stage(),
                        err.code()
                    ),
                }
            }
        } else {
            // This block is compiled into every APE build because the gate is
            // the build target, not the host. Only Windows has winmm; asking a
            // Linux host to LoadLibraryA would report a bogus refusal.
            println!("  winmm waveOut probe : skipped, this is not a Windows host");
        }
    }
    println!("production path     :");
    match LineMonitor::start(1.0) {
        Some(mut monitor) => {
            println!("  LineMonitor::start  : live, playing 300 ms");
            monitor.play_pcm(&tone(8000, 1, 300));
            std::thread::sleep(std::time::Duration::from_millis(450));
        }
        None => println!("  LineMonitor::start  : returned no backend"),
    }
}

/// A-law to linear PCM16, the standard G.711 expansion.
fn alaw_to_i16(a: u8) -> i16 {
    let x = a ^ 0x55;
    let t = (((x & 0x0f) as i32) << 4) + 8;
    let seg = ((x & 0x70) >> 4) as i32;
    let v = match seg {
        0 => t,
        1 => t + 0x108,
        _ => (t + 0x108) << (seg - 1),
    };
    if x & 0x80 != 0 {
        v as i16
    } else {
        (-v) as i16
    }
}

/// mu-law to linear PCM16, the standard G.711 expansion.
fn ulaw_to_i16(u: u8) -> i16 {
    let u = !u;
    let mut t = (((u & 0x0f) as i32) << 3) + 0x84;
    t <<= ((u & 0x70) >> 4) as u32;
    let v = if u & 0x80 != 0 { 0x84 - t } else { t - 0x84 };
    v as i16
}

#[cfg(not(windows))]
struct UnixStream {
    child: std::process::Child,
    stdin: std::process::ChildStdin,
}

#[cfg(not(windows))]
impl LineSink for UnixStream {
    fn write(&mut self, pcm: &[u8]) {
        use std::io::Write;
        let _ = self.stdin.write_all(pcm);
    }
}

#[cfg(not(windows))]
impl Drop for UnixStream {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(not(windows))]
fn unix_stream() -> Option<UnixStream> {
    use std::process::{Command, Stdio};
    // Raw PCM16 mono at 8 kHz on stdin; the players differ in spelling.
    let players: &[(&str, &[&str])] = &[
        ("aplay", &["-q", "-t", "raw", "-f", "S16_LE", "-r", "8000", "-c", "1", "-"]),
        ("pw-cat", &["--playback", "--rate=8000", "--format=s16", "--channels=1", "-"]),
    ];
    for (program, args) in players {
        if let Ok(mut child) = Command::new(program)
            .args(*args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            if let Some(stdin) = child.stdin.take() {
                tracing::info!(player = program, "monitoring the call audio on the host");
                return Some(UnixStream { child, stdin });
            }
            let _ = child.kill();
            let _ = child.wait();
        }
    }
    tracing::debug!("no host audio player for the line monitor (install aplay or pw-cat)");
    None
}

/// The calling convention winmm's exports actually use.
///
/// Cosmopolitan builds retroweb for a *Linux* target, so `extern "system"`
/// there means the System V ABI (rdi, rsi, rdx, rcx, r8, r9) while winmm reads
/// Microsoft x64 (rcx, rdx, r8, r9, then stack). The two only coincide when
/// compiling *for* Windows. Getting this wrong is not a crash: `phwo` and
/// `pwfx` arrive as NULL, so `waveOutOpen` answers MMSYSERR_INVALPARAM (11) for
/// every format and the speaker is silent. Same shape as `modem_windows.rs`.
macro_rules! win_abi {
    ($abi:tt) => {
        #[cfg(any(windows, all(feature = "ape", target_os = "linux")))]
        type FnWaveOutOpen = unsafe extern $abi fn(
            *mut *mut std::ffi::c_void,
            u32,
            *const WinWaveFormat,
            usize,
            usize,
            u32,
        ) -> u32;
        #[cfg(any(windows, test, all(feature = "ape", target_os = "linux")))]
        type FnWaveHdr = unsafe extern $abi fn(*mut std::ffi::c_void, *mut WinWaveHdr, u32) -> u32;
        #[cfg(any(windows, test, all(feature = "ape", target_os = "linux")))]
        type FnWaveHandle = unsafe extern $abi fn(*mut std::ffi::c_void) -> u32;
        #[cfg(any(windows, all(feature = "ape", target_os = "linux")))]
        type FnNoArgs = unsafe extern $abi fn() -> u32;
    };
}
#[cfg(windows)]
win_abi!("system");
#[cfg(all(feature = "ape", target_os = "linux", target_arch = "x86_64"))]
win_abi!("win64");
#[cfg(not(any(windows, all(feature = "ape", target_os = "linux", target_arch = "x86_64"))))]
win_abi!("C");

/// The calling convention compiled into this binary for winmm calls.
#[cfg(any(windows, all(feature = "ape", target_os = "linux")))]
fn abi_name() -> &'static str {
    #[cfg(windows)]
    {
        "system"
    }
    #[cfg(all(feature = "ape", target_os = "linux", target_arch = "x86_64"))]
    {
        "win64"
    }
    #[cfg(not(any(windows, all(feature = "ape", target_os = "linux", target_arch = "x86_64"))))]
    {
        "C"
    }
}

/// The DTMF matrix of ITU-T Q.23: one low group and one high group per key.
const DTMF_LOW: [f64; 4] = [697.0, 770.0, 852.0, 941.0];
const DTMF_HIGH: [f64; 4] = [1209.0, 1336.0, 1477.0, 1633.0];

/// The two tones a key makes, or None for a character with no key.
fn dtmf_pair(digit: char) -> Option<(f64, f64)> {
    let row = match digit {
        '1' | '2' | '3' => 0,
        '4' | '5' | '6' => 1,
        '7' | '8' | '9' => 2,
        '*' | '0' | '#' => 3,
        _ => return None,
    };
    let col = match digit {
        '1' | '4' | '7' | '*' => 0,
        '2' | '5' | '8' | '0' => 1,
        '3' | '6' | '9' | '#' => 2,
        _ => return None,
    };
    Some((DTMF_LOW[row], DTMF_HIGH[col]))
}

/// North American area codes that read as ordinary. The exchange is always the
/// fictional 555 with the 0100-0199 subscriber block, so the number a caller
/// hears is plausible without ever pointing at a real subscriber: these digits
/// are only ever played as tones, never dialled.
const DIALPAD_AREAS: [&str; 12] = [
    "212", "312", "415", "617", "206", "503", "612", "404", "704", "512", "214", "305",
];

fn fnv1a(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

/// The digits the dialpad plays for a destination. A destination that already
/// looks like a phone number keeps its own digits; a route name like `2` or
/// `msn` gets a plausible US number derived from it, deterministically, so the
/// same destination sounds like the same number every time.
/// The digits in `value`, if it is a phone number rather than a short label.
///
/// Seven digits is the line: that is the shortest real local number in the
/// numbering plans this dialpad has to serve, and it is what the old behaviour
/// already treated as "a number".
fn real_digits(value: &str) -> Option<String> {
    let digits: String = value.chars().filter(|c| c.is_ascii_digit()).collect();
    (digits.len() >= 7).then(|| digits[digits.len().saturating_sub(10)..].to_string())
}

/// Which of the three sources the dialpad digits came from, for the log.
///
/// The destination number is deliberately *not* logged: an operator log gets
/// pasted into bug reports and shipped in archives, and it should not carry
/// somebody's BBS line.
pub fn dialpad_digits_source(dialled: &str, resolved: Option<&str>) -> &'static str {
    if real_digits(dialled).is_some() {
        "origin"
    } else if resolved.and_then(real_digits).is_some() {
        "destination"
    } else {
        "synthetic"
    }
}

/// The DTMF digits the dialpad should play for a dial.
///
/// 1. If what was dialled is itself a phone number, play that: it is what the
///    person on the other end of the handset heard themselves enter.
/// 2. Otherwise, if the dial plan resolved the name to a phone number - a phone
///    book entry like `42` that reaches a real line - play the resolved
///    destination. Before this existed the entry's own number was ignored and
///    a fictional one was invented, which made a real dial look like a fake one
///    in the log and to the ear.
/// 3. Otherwise synthesise a number deterministically, so a label that reaches
///    no phone at all (a local PPP port, a program route) still sounds like a
///    call instead of silence, and two different labels sound different.
pub fn dialpad_digits(dialled: &str, resolved: Option<&str>) -> String {
    if let Some(digits) = real_digits(dialled).or_else(|| resolved.and_then(real_digits)) {
        return digits;
    }
    let hash = fnv1a(dialled.as_bytes());
    let area = DIALPAD_AREAS[(hash % DIALPAD_AREAS.len() as u64) as usize];
    let subscriber = 100 + (hash >> 8) % 100;
    format!("1{}555{:04}", area, subscriber)
}

/// 20 ms of one DTMF pair, or of silence, continuing `phase` where the last
/// block stopped so the tones stay coherent instead of clicking at every seam.
fn dtmf_block(pairs: Option<(f64, f64)>, phase: &mut f64, samples: usize) -> Vec<u8> {
    let mut pcm = Vec::with_capacity(samples * 2);
    let Some((low, high)) = pairs else {
        pcm.extend(std::iter::repeat_n(0u8, samples * 2));
        return pcm;
    };
    let rate = 8000.0;
    let turn = 2.0 * std::f64::consts::PI;
    for _ in 0..samples {
        // sin() wants radians: frequency times elapsed seconds times a turn.
        // Wrapping the clock at one second is continuous because every DTMF
        // frequency is a whole number of cycles per second.
        let low_wave = (low * turn * *phase).sin();
        let high_wave = (high * turn * *phase).sin();
        *phase += 1.0 / rate;
        if *phase >= 1.0 {
            *phase -= 1.0;
        }
        let value = ((low_wave + high_wave) * 8000.0).clamp(-32768.0, 32767.0) as i16;
        pcm.extend_from_slice(&value.to_le_bytes());
    }
    pcm
}

/// How long a key is held and released, in 20 ms blocks: the classic 50 ms make
/// and 50 ms break, which is what a handset or a keypad sounds like.
const DIAL_ON_BLOCKS: usize = 3;
const DIAL_OFF_BLOCKS: usize = 2;
const DIAL_BLOCK_SAMPLES: usize = 160;
/// The dial tone the line would be offering before the first key: 350 Hz plus
/// 440 Hz in North America. Two blocks of it is enough to read as a dial tone
/// without delaying the call any further.
const DIAL_TONE_BLOCKS: usize = 12;

/// The dialpad a modem would be playing while the network sets the call up.
///
/// Paced by the wall clock rather than by the RTP cadence, because the point at
/// which the far end starts sending audio is not known in advance: `due()` hands
/// out one 20 ms block at a time and returns None until the next one is due.
pub struct Dialpad {
    blocks: std::collections::VecDeque<Vec<u8>>,
    next_due: Option<std::time::Instant>,
}

impl Dialpad {
    #[cfg(test)]
    pub fn new(dialled: &str, resolved: Option<&str>) -> Self {
        Self::with_digits(dialpad_digits(dialled, resolved))
    }

    /// Build the sequence for digits that have already been chosen, so the
    /// caller can log where they came from without deriving them twice.
    pub fn with_digits(digits: String) -> Self {
        let mut phase = 0.0f64;
        let mut blocks = std::collections::VecDeque::new();
        for _ in 0..DIAL_TONE_BLOCKS {
            blocks.push_back(dtmf_block(Some((350.0, 440.0)), &mut phase, DIAL_BLOCK_SAMPLES));
        }
        // One block of gap between the dial tone and the first key.
        blocks.push_back(dtmf_block(None, &mut phase, DIAL_BLOCK_SAMPLES));
        for digit in digits.chars() {
            let pair = dtmf_pair(digit);
            for _ in 0..DIAL_ON_BLOCKS {
                blocks.push_back(dtmf_block(pair, &mut phase, DIAL_BLOCK_SAMPLES));
            }
            for _ in 0..DIAL_OFF_BLOCKS {
                blocks.push_back(dtmf_block(None, &mut phase, DIAL_BLOCK_SAMPLES));
            }
        }
        Dialpad {
            blocks,
            next_due: None,
        }
    }

    /// The next block, if the clock says it is due. Never more than one per
    /// call, so a loop that spins faster than 50 Hz cannot queue audio ahead of
    /// real time and starve the device.
    pub fn due(&mut self, now: std::time::Instant) -> Option<Vec<u8>> {
        // Start on the first call rather than on construction: the pad is built
        // when the media loop is set up, and the caller owns the clock.
        let due = *self.next_due.get_or_insert(now);
        if now < due {
            return None;
        }
        let block = self.blocks.pop_front();
        match block {
            Some(block) => {
                self.next_due = Some((due + std::time::Duration::from_millis(20)).max(due));
                Some(block)
            }
            None => {
                self.next_due = None;
                None
            }
        }
    }

    /// True while the dialpad still owns the speaker, silence gaps included: the
    /// line's own audio waits for it so the two never double-feed the device.
    pub fn playing(&self) -> bool {
        !self.blocks.is_empty()
    }
}

/// Local North American ringback, clocked in 20 ms speaker-only blocks.
#[derive(Default)]
pub struct Ringback {
    block: usize,
    phase: f64,
}

impl Ringback {
    pub fn next_block(&mut self) -> Vec<u8> {
        let pair = if self.block < 100 { Some((440.0, 480.0)) } else { None };
        self.block = (self.block + 1) % 300;
        dtmf_block(pair, &mut self.phase, DIAL_BLOCK_SAMPLES)
    }
}

/// The format a `WinWaveOut` plays at. 8 kHz mono is what a modem line is, and
/// what the speaker should use; the rest exist because a wave mapper is allowed
/// to refuse a format, and silence is a poor answer to that.
#[cfg(any(windows, test, all(feature = "ape", target_os = "linux")))]
#[derive(Clone, Copy)]
struct WaveFormatSpec {
    rate: u32,
    channels: u16,
}

#[cfg(any(windows, test, all(feature = "ape", target_os = "linux")))]
impl WaveFormatSpec {
    /// The line format is only ever named by Windows playback code and by tests;
    /// the APE-on-Linux path walks `CANDIDATES` instead.
    #[cfg(any(windows, test))]
    const LINE: WaveFormatSpec = WaveFormatSpec {
        rate: 8000,
        channels: 1,
    };
    /// Most faithful first: a fallback only ever runs if the line rate was
    /// refused, and every step up costs resampling, not correctness.
    #[cfg(any(windows, all(feature = "ape", target_os = "linux")))]
    const CANDIDATES: [WaveFormatSpec; 4] = [
        WaveFormatSpec {
            rate: 8000,
            channels: 1,
        },
        WaveFormatSpec {
            rate: 11025,
            channels: 1,
        },
        WaveFormatSpec {
            rate: 44100,
            channels: 2,
        },
        WaveFormatSpec {
            rate: 48000,
            channels: 2,
        },
    ];
    /// One 40 ms block, 16 bits per sample.
    fn block_bytes(self) -> usize {
        (self.rate as usize / 25) * self.channels as usize * 2
    }
    fn label(self) -> String {
        format!("{} Hz {} ch", self.rate, self.channels)
    }
}

/// Where the Windows audio stack said no. Every variant is reported, because a
/// speaker that quietly does nothing is indistinguishable from a silent line.
#[cfg(any(windows, all(feature = "ape", target_os = "linux")))]
enum OpenError {
    WinmmUnavailable,
    MissingExport(&'static str),
    WaveOutOpen(u32),
}

#[cfg(any(windows, all(feature = "ape", target_os = "linux")))]
impl OpenError {
    fn stage(&self) -> &'static str {
        match self {
            OpenError::WinmmUnavailable => "LoadLibraryA(winmm.dll)",
            OpenError::MissingExport(name) => name,
            OpenError::WaveOutOpen(_) => "waveOutOpen",
        }
    }
    /// The MMRESULT, or the classic winmm "no such export" marker.
    fn code(&self) -> u32 {
        match self {
            OpenError::WinmmUnavailable => 6,
            OpenError::MissingExport(_) => 0xFFFF_FFFE,
            OpenError::WaveOutOpen(code) => *code,
        }
    }
}

#[cfg(any(windows, test, all(feature = "ape", target_os = "linux")))]
struct WinWaveOut {
    handle: *mut std::ffi::c_void,
    spec: WaveFormatSpec,
    block_bytes: usize,
    headers: Vec<WinWaveHdr>,
    buffers: Vec<Vec<u8>>,
    /// True while a header is in the device queue. The `WHDR_*` flags alone
    /// cannot say: a header whose write was rejected never went in flight, and
    /// counting it as queued would strand that slot for the rest of the call.
    queued: Vec<bool>,
    prepare: FnWaveHdr,
    write: FnWaveHdr,
    unprepare: FnWaveHdr,
    reset: FnWaveHandle,
    close: FnWaveHandle,
    frames: usize,
    bytes: usize,
    dropped: usize,
    reported: bool,
}

#[cfg(any(windows, test, all(feature = "ape", target_os = "linux")))]
#[repr(C)]
struct WinWaveHdr {
    lp_data: *mut u8,
    dw_buffer_length: u32,
    dw_bytes_recorded: u32,
    dw_user: usize,
    dw_flags: u32,
    dw_loops: u32,
    lp_next: *mut std::ffi::c_void,
    reserved: usize,
}

#[cfg(any(windows, test, all(feature = "ape", target_os = "linux")))]
#[repr(C)]
#[derive(Clone, Copy)]
struct WinWaveFormat {
    w_format_tag: u16,
    n_channels: u16,
    n_samples_per_sec: u32,
    n_avg_bytes_per_sec: u32,
    n_block_align: u16,
    w_bits_per_sample: u16,
    cb_size: u16,
}

/// Resample 8 kHz mono PCM16 into `spec`. Linear interpolation, integer only:
/// at a whole-number ratio (8 kHz to 48 kHz) every source sample is repeated
/// exactly, and elsewhere the tones stay in tune, which is all a modem speaker
/// needs. A no-op when the device already runs at the line rate.
#[cfg(any(windows, test, all(feature = "ape", target_os = "linux")))]
fn expand(source: &[u8], spec: WaveFormatSpec, out: &mut Vec<u8>) {
    let samples = source.len() / 2;
    if samples == 0 {
        return;
    }
    let rate = spec.rate.max(1) as u64;
    let total = (samples as u64 * rate / 8000).max(1) as usize;
    out.reserve(total * spec.channels as usize * 2);
    for index in 0..total as u64 {
        let position = index * 8000;
        let left = (position / rate) as usize;
        let remainder = position % rate;
        let right = (left + 1).min(samples - 1);
        let a = i16::from_le_bytes([source[left * 2], source[left * 2 + 1]]) as i64;
        let b = i16::from_le_bytes([source[right * 2], source[right * 2 + 1]]) as i64;
        let value = if remainder == 0 {
            a
        } else {
            a + (b - a) * remainder as i64 / rate as i64
        };
        let sample = (value.clamp(i16::MIN as i64, i16::MAX as i64)) as i16;
        for _ in 0..spec.channels {
            out.extend_from_slice(&sample.to_le_bytes());
        }
    }
}

/// A short test tone, so a probe can be heard as well as logged.
fn tone(rate: u32, channels: u16, milliseconds: u32) -> Vec<u8> {
    let samples = rate as usize * milliseconds as usize / 1000;
    // Half a period of a 440 Hz square wave. Dividing the rate by 440 instead
    // gives a 222 Hz tone, which the Wine capture measured, so the label here
    // and the pitch you hear have to agree.
    let half_period = (rate as usize / 880).max(1);
    let mut pcm = Vec::with_capacity(samples * channels as usize * 2);
    for index in 0..samples {
        // A square wave: unmistakably artificial, easy to hear, and it cannot
        // be confused with modem noise.
        let amplitude = if (index / half_period) % 2 == 0 { 9000 } else { -9000 };
        for _ in 0..channels {
            pcm.extend_from_slice(&(amplitude as i16).to_le_bytes());
        }
    }
    pcm
}

#[cfg(test)]
mod tone_tests {
    /// The probe tone has to be the pitch the output says it is.
    #[test]
    fn the_probe_tone_repeats_every_period() {
        let pcm = crate::modem_sound::tone(8000, 1, 100);
        let samples: Vec<i16> = pcm
            .chunks(2)
            .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        assert_eq!(samples.len(), 800, "100 ms at 8 kHz");
        // A 440 Hz square wave at 8 kHz: half a period is 8000/880 = 9 samples,
        // so the whole period is 18 samples and the pitch is 444 Hz. Dividing
        // the rate by 440 instead would give 222 Hz.
        let half = 8000 / 880;
        for (index, value) in samples.iter().enumerate() {
            let expected = if (index / half) % 2 == 0 { 9000 } else { -9000 };
            assert_eq!(*value, expected, "sample {} is not a 440 Hz square wave", index);
        }
    }
}

#[cfg(any(windows, test, all(feature = "ape", target_os = "linux")))]
impl WinWaveOut {
    const WHDR_DONE: u32 = 0x01;
    const WHDR_PREPARED: u32 = 0x02;
    /// WAVERR_STILL_PLAYING: the buffer the caller wanted to release is still
    /// playing, so it must not be refilled yet.
    #[cfg(any(windows, test))]
    const STILL_PLAYING: u32 = 33;
    const BUFFERS: usize = 8;
    /// `waveOutPrepareHeader` and `waveOutUnprepareHeader` take `cbwh`, the
    /// size of the WAVEHDR structure in bytes, and winmm rejects the call when
    /// it is wrong. Passing 0 makes every prepare fail, which is a silent
    /// speaker: the device opens, nothing is ever queued.
    const HEADER_BYTES: u32 = std::mem::size_of::<WinWaveHdr>() as u32;

    /// Open the line format if the host takes it, otherwise fall back.
    #[cfg(any(windows, all(feature = "ape", target_os = "linux")))]
    fn open() -> Option<WinWaveOut> {
        let mut refusals = Vec::new();
        for spec in WaveFormatSpec::CANDIDATES {
            match Self::open_format(spec) {
                Ok(sink) => {
                    if !matches!(
                        sink.spec,
                        WaveFormatSpec {
                            rate: 8000,
                            channels: 1
                        }
                    ) {
                        tracing::info!(
                            format = sink.spec.label(),
                            "the modem speaker fell back from 8 kHz mono"
                        );
                    }
                    return Some(sink);
                }
                Err(err) => refusals.push(format!("{}: {}", spec.label(), err.stage())),
            }
        }
        tracing::warn!(
            refusals = refusals.join(", "),
            abi = abi_name(),
            "no Windows audio format would take the modem speaker"
        );
        None
    }

    #[cfg(any(windows, all(feature = "ape", target_os = "linux")))]
    fn open_format(spec: WaveFormatSpec) -> Result<WinWaveOut, OpenError> {
        use std::ffi::c_void;
        // Dynamic winmm loading, the same trick as windows_playback: one ABI
        // shape (extern "system") covers both the APE and Windows builds, where
        // the x64 calling conventions coincide.
        #[cfg(all(feature = "ape", target_os = "linux"))]
        unsafe extern "C" {
            fn LoadLibraryA(name: *const u8) -> *mut c_void;
            fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
        }
        #[cfg(windows)]
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn LoadLibraryA(name: *const u8) -> *mut c_void;
            fn GetProcAddress(module: *mut c_void, name: *const u8) -> *mut c_void;
        }
        unsafe {
            let module = LoadLibraryA(b"winmm.dll\0".as_ptr());
            if module.is_null() {
                return Err(OpenError::WinmmUnavailable);
            }
            macro_rules! symbol {
                ($name:literal, $ty:ty) => {{
                    let name = std::ffi::CString::new($name).unwrap();
                    let ptr = GetProcAddress(module, name.as_ptr().cast());
                    if ptr.is_null() {
                        return Err(OpenError::MissingExport($name));
                    }
                    std::mem::transmute::<*mut c_void, $ty>(ptr)
                }};
            }
            let open = symbol!("waveOutOpen", FnWaveOutOpen);
            let prepare = symbol!("waveOutPrepareHeader", FnWaveHdr);
            let write = symbol!("waveOutWrite", FnWaveHdr);
            let unprepare = symbol!("waveOutUnprepareHeader", FnWaveHdr);
            let reset = symbol!("waveOutReset", FnWaveHandle);
            let close = symbol!("waveOutClose", FnWaveHandle);
            let num_devs = symbol!("waveOutGetNumDevs", FnNoArgs);
            let format = WinWaveFormat {
                w_format_tag: 1,
                n_channels: spec.channels,
                n_samples_per_sec: spec.rate,
                n_avg_bytes_per_sec: spec.rate * spec.channels as u32 * 2,
                n_block_align: spec.channels * 2,
                w_bits_per_sample: 16,
                cb_size: 0,
            };
            let mut handle: *mut c_void = std::ptr::null_mut();
            // WAVE_MAPPER picks the default output; callback-less polling.
            // A sane device count next to a refused open points at how the
            // arguments were passed rather than at the machine having no
            // audio: this call takes none, the one below takes six.
            let devices = num_devs();
            let opened = open(&mut handle, u32::MAX, &format, 0, 0, 0);
            if opened != 0 || handle.is_null() {
                tracing::debug!(
                    format = spec.label(),
                    code = opened,
                    devices,
                    abi = abi_name(),
                    "waveOutOpen refused this format"
                );
                return Err(OpenError::WaveOutOpen(opened));
            }
            tracing::info!(
                format = spec.label(),
                devices = devices,
                buffers = Self::BUFFERS,
                block_bytes = spec.block_bytes(),
                header_bytes = Self::HEADER_BYTES,
                "the modem speaker opened the Windows waveform output"
            );
            let block_bytes = spec.block_bytes();
            let mut headers = Vec::with_capacity(Self::BUFFERS);
            let mut buffers = Vec::with_capacity(Self::BUFFERS);
            let mut queued = Vec::with_capacity(Self::BUFFERS);
            for _ in 0..Self::BUFFERS {
                buffers.push(vec![0u8; block_bytes]);
                queued.push(false);
                headers.push(WinWaveHdr {
                    lp_data: std::ptr::null_mut(),
                    dw_buffer_length: 0,
                    dw_bytes_recorded: 0,
                    dw_user: 0,
                    dw_flags: 0,
                    dw_loops: 0,
                    lp_next: std::ptr::null_mut(),
                    reserved: 0,
                });
            }
            Ok(WinWaveOut {
                handle,
                spec,
                block_bytes,
                headers,
                buffers,
                queued,
                prepare,
                write,
                unprepare,
                reset,
                close,
                frames: 0,
                bytes: 0,
                dropped: 0,
                reported: false,
            })
        }
    }

    /// Say once, with the code, why audio stopped reaching the device. A
    /// repeating warn every 20 ms would bury the dial log.
    fn report(&mut self, stage: &str, code: u32) {
        if self.reported {
            return;
        }
        self.reported = true;
        tracing::warn!(
            stage,
            code,
            "the modem speaker cannot queue audio on the Windows host"
        );
    }
}

#[cfg(any(windows, test, all(feature = "ape", target_os = "linux")))]
impl LineSink for WinWaveOut {
    /// Takes 8 kHz mono PCM16 at any length: a late burst is resampled and
    /// split into device-sized blocks rather than truncated, which would cut
    /// tones short.
    fn write(&mut self, pcm: &[u8]) {
        let mut out = Vec::with_capacity(pcm.len() + 2);
        expand(pcm, self.spec, &mut out);
        let block = self.block_bytes;
        let mut offset = 0;
        while offset < out.len() {
            let end = (offset + block).min(out.len());
            self.write_chunk(&out[offset..end]);
            offset = end;
        }
    }
}

#[cfg(any(windows, test, all(feature = "ape", target_os = "linux")))]
impl WinWaveOut {
    fn write_chunk(&mut self, pcm: &[u8]) {
        let count = pcm.len().min(self.block_bytes);
        if count == 0 {
            return;
        }
        let mut busy = true;
        // Reuse a buffer the device has finished with; drop the frame when
        // everything is still queued (shorter is better than late).
        for slot in 0..Self::BUFFERS {
            let in_flight =
                self.queued[slot] && self.headers[slot].dw_flags & Self::WHDR_DONE == 0;
            if in_flight {
                continue;
            }
            busy = false;
            unsafe {
                if self.headers[slot].dw_flags & Self::WHDR_PREPARED != 0 {
                    let rc =
                        (self.unprepare)(self.handle, &mut self.headers[slot], Self::HEADER_BYTES);
                    if rc != 0 {
                        // Either it is genuinely still playing, and the DONE
                        // bit will catch up, or it was never in the queue.
                        // Either way this slot is not reusable right now, and
                        // because it stays marked prepared we will never
                        // overwrite a buffer the driver is reading.
                        self.queued[slot] = false;
                        continue;
                    }
                }
                let buffer = &mut self.buffers[slot];
                buffer[..count].copy_from_slice(&pcm[..count]);
                self.headers[slot].lp_data = buffer.as_mut_ptr();
                self.headers[slot].dw_buffer_length = count as u32;
                self.headers[slot].dw_bytes_recorded = 0;
                self.headers[slot].dw_loops = 0;
                // MSDN: dwFlags must be zero before preparing.
                self.headers[slot].dw_flags = 0;
                let prepared =
                    (self.prepare)(self.handle, &mut self.headers[slot], Self::HEADER_BYTES);
                if prepared != 0 {
                    self.report("waveOutPrepareHeader", prepared);
                    return;
                }
                let written =
                    (self.write)(self.handle, &mut self.headers[slot], Self::HEADER_BYTES);
                if written != 0 {
                    self.queued[slot] = false;
                    self.report("waveOutWrite", written);
                    return;
                }
                self.queued[slot] = true;
                self.frames += 1;
                self.bytes += count;
            }
            return;
        }
        if busy {
            self.dropped += 1;
            if self.dropped == 20 {
                tracing::warn!(
                    "the Windows audio output is falling behind; the modem speaker is dropping frames"
                );
            }
        }
    }
}

#[cfg(any(windows, test, all(feature = "ape", target_os = "linux")))]
impl Drop for WinWaveOut {
    fn drop(&mut self) {
        unsafe {
            // Reset cancels the queued buffers synchronously. Waiting for them
            // to play out instead would stall the thread that is switching the
            // modem into data mode.
            let _ = (self.reset)(self.handle);
            for slot in 0..Self::BUFFERS {
                if self.headers[slot].dw_flags & Self::WHDR_PREPARED != 0 {
                    let _ =
                        (self.unprepare)(self.handle, &mut self.headers[slot], Self::HEADER_BYTES);
                }
            }
            let closed = (self.close)(self.handle);
            if closed != 0 {
                tracing::debug!(code = closed, "waveOutClose reported an error");
            }
        }
        tracing::info!(
            format = self.spec.label(),
            frames = self.frames,
            bytes = self.bytes,
            dropped = self.dropped,
            "the modem speaker released the Windows audio output"
        );
    }
}

#[cfg(test)]
mod win_abi_tests {
    /// Offsets, not sizes: Windows declares WAVEFORMATEX under
    /// `#pragma pack(push,1)`, so the packed struct is 18 bytes while our
    /// `repr(C)` copy carries trailing padding. That padding is harmless — no
    /// size is ever passed for the format struct — but every field offset has
    /// to land where mmeapi.h puts it, and WAVEHDR's size *is* handed to winmm
    /// as `cbwh`, so it has to be exactly 48.
    #[test]
    fn wave_structs_match_the_windows_abi() {
        assert_eq!(std::mem::size_of::<super::WinWaveHdr>(), 48);
        assert_eq!(std::mem::align_of::<super::WinWaveHdr>(), 8);
        assert_eq!(super::WinWaveOut::HEADER_BYTES, 48);
        assert_eq!(super::WinWaveOut::WHDR_DONE, 1);
        assert_eq!(super::WinWaveOut::WHDR_PREPARED, 2);
        assert_eq!(super::WinWaveOut::STILL_PLAYING, 33);

        let header = super::WinWaveHdr {
            lp_data: std::ptr::null_mut(),
            dw_buffer_length: 0,
            dw_bytes_recorded: 0,
            dw_user: 0,
            dw_flags: 0,
            dw_loops: 0,
            lp_next: std::ptr::null_mut(),
            reserved: 0,
        };
        let base = &header as *const _ as usize;
        let fields = [
            (&raw const header.lp_data as *const u8, 0),
            (&raw const header.dw_buffer_length as *const u8, 8),
            (&raw const header.dw_bytes_recorded as *const u8, 12),
            (&raw const header.dw_user as *const u8, 16),
            (&raw const header.dw_flags as *const u8, 24),
            (&raw const header.dw_loops as *const u8, 28),
            (&raw const header.lp_next as *const u8, 32),
            (&raw const header.reserved as *const u8, 40),
        ];
        for (field, offset) in fields {
            assert_eq!(field as usize - base, offset, "WAVEHDR field offset");
        }

        let format = super::WinWaveFormat {
            w_format_tag: 1,
            n_channels: 1,
            n_samples_per_sec: 8000,
            n_avg_bytes_per_sec: 16000,
            n_block_align: 2,
            w_bits_per_sample: 16,
            cb_size: 0,
        };
        let base = &format as *const _ as usize;
        let fields = [
            (&raw const format.w_format_tag as *const u8, 0),
            (&raw const format.n_channels as *const u8, 2),
            (&raw const format.n_samples_per_sec as *const u8, 4),
            (&raw const format.n_avg_bytes_per_sec as *const u8, 8),
            (&raw const format.n_block_align as *const u8, 12),
            (&raw const format.w_bits_per_sample as *const u8, 14),
            (&raw const format.cb_size as *const u8, 16),
        ];
        for (field, offset) in fields {
            assert_eq!(
                field as usize - base,
                offset,
                "WAVEFORMATEX field offset"
            );
        }
    }

    #[test]
    fn block_sizes_are_forty_milliseconds() {
        use super::WaveFormatSpec;
        assert_eq!(WaveFormatSpec::LINE.block_bytes(), 640);
        assert_eq!(
            WaveFormatSpec {
                rate: 44100,
                channels: 2
            }
            .block_bytes(),
            7056
        );
        assert_eq!(
            WaveFormatSpec {
                rate: 48000,
                channels: 2
            }
            .block_bytes(),
            7680
        );
    }

    #[test]
    fn the_line_format_passes_the_data_through_untouched() {
        let source: Vec<u8> = super::tone(8000, 1, 20);
        let mut out = Vec::new();
        super::expand(&source, super::WaveFormatSpec::LINE, &mut out);
        assert_eq!(out, source, "8 kHz mono must not be altered");
    }

    #[test]
    fn resampling_up_keeps_pitch_and_duplicates_samples_exactly() {
        // 8 kHz to 48 kHz is a whole-number ratio, so interpolation has to
        // repeat each source sample six times and change nothing else.
        let source: Vec<u8> = (0..160i16)
            .flat_map(|value| value.to_le_bytes())
            .collect();
        let mut out = Vec::new();
        super::expand(
            &source,
            super::WaveFormatSpec {
                rate: 48000,
                channels: 1,
            },
            &mut out,
        );
        assert_eq!(out.len(), 160 * 6 * 2);
        let got: Vec<i16> = out
            .chunks(2)
            .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        for (index, value) in got.iter().enumerate() {
            assert_eq!(*value, index as i16 / 6, "sample {}", index);
        }
    }

    #[test]
    fn mono_becomes_stereo_without_losing_the_level() {
        let source: Vec<u8> = 12000i16.to_le_bytes().into_iter().cycle().take(4).collect();
        let mut out = Vec::new();
        super::expand(
            &source,
            super::WaveFormatSpec {
                rate: 11025,
                channels: 2,
            },
            &mut out,
        );
        assert!(out.len() >= 4);
        let first = i16::from_le_bytes([out[0], out[1]]);
        let second = i16::from_le_bytes([out[2], out[3]]);
        assert_eq!(first, 12000);
        assert_eq!(second, 12000);
    }

    /// A stand-in for winmm that enforces the documented contract: the third
    /// argument of `waveOutPrepareHeader`/`waveOutUnprepareHeader`/
    /// `waveOutWrite` is the size of the WAVEHDR, and a wrong size is an error.
    /// Without this the queueing logic can only be checked by ear on a Windows
    /// box, which is how a `cbwh` of 0 reached a release.
    struct FakeDevice {
        prepared: usize,
        queued: usize,
        bad_size: usize,
        /// True when the device plays a buffer before the next call, which is
        /// what a healthy sound card looks like from a 20 ms producer.
        drains: bool,
    }
    /// The fake device is process-wide, as winmm is, so the tests that drive it
    /// have to take turns instead of sharing counters.
    static GUARD: std::sync::Mutex<()> = std::sync::Mutex::new(());
    static FAKE: std::sync::Mutex<FakeDevice> = std::sync::Mutex::new(FakeDevice {
        prepared: 0,
        queued: 0,
        bad_size: 0,
        drains: true,
    });

    fn serialised() -> std::sync::MutexGuard<'static, ()> {
        match GUARD.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    fn state() -> std::sync::MutexGuard<'static, FakeDevice> {
        match FAKE.lock() {
            Ok(guard) => guard,
            Err(poisoned) => poisoned.into_inner(),
        }
    }

    /// The stand-in device has to be called the same way winmm would be, which
    /// on a Cosmopolitan build is Microsoft x64 rather than the host default.
    /// Same cfg arms as `win_abi!`, so the aliases and the fakes always agree.
    macro_rules! define_device_fakes {
        ($abi:tt) => {
        unsafe extern $abi fn fake_prepare(
        _handle: *mut std::ffi::c_void,
        header: *mut super::WinWaveHdr,
        size: u32,
    ) -> u32 {
        let mut fake = state();
        if size != std::mem::size_of::<super::WinWaveHdr>() as u32 {
            fake.bad_size += 1;
            return 1;
        }
        (*header).dw_flags |= super::WinWaveOut::WHDR_PREPARED;
        fake.prepared += 1;
        0
    }

        unsafe extern $abi fn fake_write(
        _handle: *mut std::ffi::c_void,
        header: *mut super::WinWaveHdr,
        size: u32,
    ) -> u32 {
        let mut fake = state();
        if size != std::mem::size_of::<super::WinWaveHdr>() as u32 {
            fake.bad_size += 1;
            return 1;
        }
        if (*header).dw_flags & super::WinWaveOut::WHDR_PREPARED == 0 {
            return 1;
        }
        fake.queued += 1;
        if fake.drains {
            (*header).dw_flags |= super::WinWaveOut::WHDR_DONE;
        }
        0
    }

        unsafe extern $abi fn fake_unprepare(
        _handle: *mut std::ffi::c_void,
        header: *mut super::WinWaveHdr,
        size: u32,
    ) -> u32 {
        let mut fake = state();
        if size != std::mem::size_of::<super::WinWaveHdr>() as u32 {
            fake.bad_size += 1;
            return 1;
        }
        (*header).dw_flags &= !(super::WinWaveOut::WHDR_PREPARED | super::WinWaveOut::WHDR_DONE);
        0
    }

        unsafe extern $abi fn fake_noop(_handle: *mut std::ffi::c_void) -> u32 {
        0
    }

        };
    }
    #[cfg(windows)]
    define_device_fakes!("system");
    #[cfg(all(feature = "ape", target_os = "linux", target_arch = "x86_64"))]
    define_device_fakes!("win64");
    #[cfg(not(any(windows, all(feature = "ape", target_os = "linux", target_arch = "x86_64"))))]
    define_device_fakes!("C");

    fn device(drains: bool) -> super::WinWaveOut {
        let spec = super::WaveFormatSpec::LINE;
        let mut fake = state();
        *fake = FakeDevice {
            prepared: 0,
            queued: 0,
            bad_size: 0,
            drains,
        };
        drop(fake);
        let mut headers = Vec::new();
        let mut buffers = Vec::new();
        let mut queued = Vec::new();
        for _ in 0..super::WinWaveOut::BUFFERS {
            headers.push(super::WinWaveHdr {
                lp_data: std::ptr::null_mut(),
                dw_buffer_length: 0,
                dw_bytes_recorded: 0,
                dw_user: 0,
                dw_flags: 0,
                dw_loops: 0,
                lp_next: std::ptr::null_mut(),
                reserved: 0,
            });
            buffers.push(vec![0u8; spec.block_bytes()]);
            queued.push(false);
        }
        super::WinWaveOut {
            handle: std::ptr::null_mut(),
            spec,
            block_bytes: spec.block_bytes(),
            headers,
            buffers,
            queued,
            prepare: fake_prepare,
            write: fake_write,
            unprepare: fake_unprepare,
            reset: fake_noop,
            close: fake_noop,
            frames: 0,
            bytes: 0,
            dropped: 0,
            reported: false,
        }
    }

    fn frame(samples: usize) -> Vec<u8> {
        let mut pcm = Vec::with_capacity(samples * 2);
        for index in 0..samples {
            pcm.extend_from_slice(&((index as i16).wrapping_mul(40)).to_le_bytes());
        }
        pcm
    }

    /// The regression itself: 20 frames of a 20 ms RTP cadence must all reach
    /// the device, and no call may be rejected for a bad header size.
    #[test]
    fn frames_are_queued_with_a_valid_header_size() {
        let _serial = serialised();
        let mut sink = device(true);
        for _ in 0..20 {
            crate::modem_sound::LineSink::write(&mut sink, &frame(160));
        }
        let fake = state();
        assert_eq!(fake.bad_size, 0, "winmm was handed a wrong cbwh");
        assert_eq!(fake.queued, 20);
        assert_eq!(sink.frames, 20);
        assert_eq!(sink.bytes, 20 * 320);
        assert_eq!(sink.dropped, 0);
        assert!(!sink.reported, "the speaker gave up even though audio queued");
    }

    /// A slow device must degrade to dropped frames, never to a stranded slot
    /// that stops the speaker after eight buffers.
    #[test]
    fn a_stalled_device_drops_instead_of_stranding_the_queue() {
        let _serial = serialised();
        let mut sink = device(false);
        for _ in 0..20 {
            crate::modem_sound::LineSink::write(&mut sink, &frame(160));
        }
        let fake = state();
        assert_eq!(fake.queued, super::WinWaveOut::BUFFERS);
        assert_eq!(sink.frames, super::WinWaveOut::BUFFERS);
        assert_eq!(sink.dropped, 20 - super::WinWaveOut::BUFFERS);
        assert!(!sink.reported);
    }

    /// Late packets arrive in bursts: the surplus has to be split across
    /// buffers instead of being cut off at one block.
    #[test]
    fn an_oversized_burst_is_split_not_truncated() {
        let _serial = serialised();
        let mut sink = device(true);
        crate::modem_sound::LineSink::write(&mut sink, &frame(1000));
        let fake = state();
        // 2000 bytes is 640 + 640 + 640 + 80: four buffers, nothing lost.
        assert_eq!(fake.queued, 4, "a 2000 byte burst must split into four writes");
        assert_eq!(sink.bytes, 2000);
        assert_eq!(sink.frames, 4);
    }
}

#[cfg(test)]
mod gain_tests {
    /// `RETROWEB_MODEM_SPEAKER_WAV` is process-global and cargo runs tests in
    /// parallel, so without this the tests read each other's capture file: one
    /// saw 320 samples where it wrote 160, the other saw no file at all.
    static ENV_GUARD: std::sync::Mutex<()> = std::sync::Mutex::new(());

    /// Push a known A-law frame through the real sink selection and read back
    /// what the host was handed. This is the operator's rule - greyed slider
    /// means full volume, `ATL2` means half of that - checked on the bytes that
    /// leave the mixer, not on the setting alone.
    fn captured(gain: f32, tag: &str) -> Vec<i16> {
        let path = std::env::temp_dir().join(format!(
            "retroweb-speaker-{}-{}-{}.wav",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0)
        ));
        std::env::set_var("RETROWEB_MODEM_SPEAKER_WAV", &path);
        {
            let mut monitor =
                crate::modem_sound::LineMonitor::start(gain).expect("the capture sink always exists");
            // 0xFF decodes loud, 0x55 quiet: a frame with real level in it.
            let frame: Vec<u8> = (0..160).map(|i| if i % 2 == 0 { 0xFF } else { 0x55 }).collect();
            monitor.push(&frame, &frame, true);
        }
        std::env::remove_var("RETROWEB_MODEM_SPEAKER_WAV");
        let raw = std::fs::read(&path).expect("the capture file was written");
        let _ = std::fs::remove_file(&path);
        // A muted speaker writes no samples at all, which leaves only the
        // header; that is the correct result, not a missing capture.
        assert!(raw.len() >= 44, "the wav header at minimum");
        raw[44..]
            .chunks(2)
            .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
            .collect()
    }

    fn peak(samples: &[i16]) -> i32 {
        samples.iter().map(|v| v.abs() as i32).max().unwrap_or(0)
    }

    #[test]
    fn the_commanded_level_scales_what_the_host_receives() {
        let _serial = ENV_GUARD.lock().unwrap_or_else(|p| p.into_inner());
        let full = captured(1.0, "full");
        let half = captured(0.5, "half");
        let quarter = captured(0.25, "quarter");
        let muted = captured(0.0, "muted");
        let loud = peak(&full);
        assert!(loud > 200, "a real frame must not be near-silent, got {}", loud);
        assert_eq!(samples_of(&half), samples_of(&full));
        assert!(peak(&half) * 2 - loud <= 2, "ATL2 should be half: {} vs {}", peak(&half), loud);
        assert!(peak(&quarter) * 4 - loud <= 4, "ATL1 should be a quarter: {} vs {}", peak(&quarter), loud);
        assert_eq!(peak(&muted), 0, "explicit zero gain must be silent at the device");
        assert_eq!(samples_of(&muted), 0, "nothing is written while muted");
    }

    fn samples_of(samples: &[i16]) -> usize {
        samples.len()
    }

    /// Changing `ATL` mid-call has to change the *next* frame, not wait for the
    /// next dial. One monitor, one file: the frame written before `set_gain`
    /// and the one after it are adjacent regions of the same capture.
    #[test]
    fn set_gain_takes_effect_on_the_next_frame() {
        let _serial = ENV_GUARD.lock().unwrap_or_else(|p| p.into_inner());
        let path = std::env::temp_dir().join(format!(
            "retroweb-speaker-live-{}-{}.wav",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.subsec_nanos())
                .unwrap_or(0)
        ));
        std::env::set_var("RETROWEB_MODEM_SPEAKER_WAV", &path);
        let frame: Vec<u8> = (0..160).map(|i| if i % 2 == 0 { 0xFF } else { 0x55 }).collect();
        {
            let mut monitor = crate::modem_sound::LineMonitor::start(1.0).unwrap();
            monitor.push(&frame, &frame, true);
            monitor.set_gain(0.25);
            monitor.push(&frame, &frame, true);
        }
        std::env::remove_var("RETROWEB_MODEM_SPEAKER_WAV");
        let raw = std::fs::read(&path).expect("the capture file was written");
        let _ = std::fs::remove_file(&path);
        // pcm() skips the 44 byte header itself, so slice by samples here.
        let all = pcm(&raw);
        assert!(all.len() >= 320, "two 160 sample frames, got {}", all.len());
        let before = &all[0..160];
        let after = &all[160..320];
        let loud = peak(&before);
        assert!(loud > 200, "the first frame is at full level, got {}", loud);
        assert!(
            peak(&after) <= loud / 4 + 2,
            "ATL2 mid-call must attenuate the very next frame: {} vs {}",
            peak(&after),
            loud
        );
    }

    fn pcm(raw: &[u8]) -> Vec<i16> {
        if raw.len() <= 44 {
            return Vec::new();
        }
        raw[44..]
            .chunks(2)
            .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
            .collect()
    }
}

#[cfg(test)]
mod dialpad_tests {
    fn energy_at(samples: &[i16], freq: f64) -> f64 {
        let rate = 8000.0;
        let w = 2.0 * std::f64::consts::PI * freq / rate;
        let coeff = 2.0 * w.cos();
        let (mut s1, mut s2) = (0.0f64, 0.0f64);
        for sample in samples {
            let s0 = *sample as f64 / 32768.0 + coeff * s1 - s2;
            s2 = s1;
            s1 = s0;
        }
        (s1 * s1 + s2 * s2 - coeff * s1 * s2).max(0.0).sqrt()
    }

    fn to_samples(pcm: &[u8]) -> Vec<i16> {
        pcm.chunks(2)
            .map(|pair| i16::from_le_bytes([pair[0], pair[1]]))
            .collect()
    }

    #[test]
    fn a_key_makes_its_two_group_freqs_and_nothing_else() {
        // '5' is the centre key: 770 Hz low group, 1336 Hz high group.
        let mut phase = 0.0;
        let block = super::dtmf_block(super::dtmf_pair('5'), &mut phase, 1600);
        let samples = to_samples(&block);
        let low = energy_at(&samples, 770.0);
        let high = energy_at(&samples, 1336.0);
        assert!(low > 20.0 && high > 20.0, "both groups must sound: {low} {high}");
        for wrong in [697.0, 852.0, 941.0, 1209.0, 1477.0, 1633.0, 440.0] {
            assert!(
                energy_at(&samples, wrong) < low / 4.0,
                "{wrong} Hz leaked into the tone for 5"
            );
        }
    }

    #[test]
    fn every_key_has_a_unique_pair() {
        let mut seen = std::collections::HashSet::new();
        for digit in "0123456789*#".chars() {
            // f64 is not Hash, so compare the bit patterns of the pair.
            let (low, high) = super::dtmf_pair(digit).expect("every key has a pair");
            assert!(
                seen.insert((low.to_bits(), high.to_bits())),
                "{digit} repeats another key's pair"
            );
        }
        assert_eq!(seen.len(), 12);
        assert!(super::dtmf_pair('x').is_none());
    }

    #[test]
    fn a_short_route_name_becomes_a_stable_us_number() {
        let first = super::dialpad_digits("2", None);
        assert_eq!(first, super::dialpad_digits("2", None), "must be consistent");
        assert_eq!(first.len(), 11, "1 + area + 555 + line, got {first}");
        assert!(first.starts_with('1'));
        assert!(first.contains("555"), "{first} should use the fictional exchange");
        assert!(first.chars().all(|c| c.is_ascii_digit()));
        // Different destinations, different numbers: 212-555 and 415-555 are not
        // the same call, and the operator can tell them apart by ear.
        let mut distinct = std::collections::HashSet::new();
        for name in ["2", "21", "msn", "127", "aol", "compuserve"] {
            assert!(distinct.insert(super::dialpad_digits(name, None)), "{name} collided");
        }
        assert_eq!(distinct.len(), 6);
    }

    #[test]
    fn a_real_number_keeps_its_own_digits() {
        assert_eq!(super::dialpad_digits("+1 (415) 555-1234", None), "4155551234");
        assert_eq!(super::dialpad_digits("0800 91 1234", None), "0800911234");
        // A 3-digit short code is not a phone number, so it gets one.
        assert_eq!(super::dialpad_digits("911", None).len(), 11);
    }

    /// The three-step rule, one test each.
    ///
    /// 1. a dialled number wins over anything the dial plan resolved.
    #[test]
    fn a_dialled_number_wins_over_the_resolved_destination() {
        assert_eq!(
            super::dialpad_digits("+1 (415) 555-1234", Some("15414424422")),
            "4155551234"
        );
        assert_eq!(
            super::dialpad_digits_source("+1 (415) 555-1234", Some("15414424422")),
            "origin"
        );
    }

    /// 2. a phone book name that resolves to a real line plays that line. This
    ///    is the bug: entry `42` reached a live BBS modem while the dialpad
    ///    invented `14045550126` and the log looked like a call to nowhere.
    #[test]
    fn a_short_name_plays_the_resolved_destination() {
        assert_eq!(super::dialpad_digits("42", Some("1 541 442 4422")), "5414424422");
        assert_eq!(super::dialpad_digits("42", Some("15414424422")), "5414424422");
        assert_eq!(super::dialpad_digits_source("42", Some("15414424422")), "destination");
    }

    /// 3. only a name that resolves to nothing gets a synthetic number.
    #[test]
    fn only_an_unresolved_name_gets_a_synthetic_number() {
        assert_eq!(super::dialpad_digits_source("2", None), "synthetic");
        assert_eq!(super::dialpad_digits_source("2", Some("")), "synthetic");
        assert_eq!(super::dialpad_digits_source("2", Some("42")), "synthetic");
        assert_eq!(super::dialpad_digits("2", Some("")).len(), 11);
        // A destination that is not a phone number must not be played either:
        // a sip URI has digits in it that mean nothing as DTMF.
        assert_eq!(super::dialpad_digits_source("2", Some("sip:gate")), "synthetic");
    }

    #[test]
    fn the_dialpad_paces_one_block_per_twenty_milliseconds() {
        let start = std::time::Instant::now();
        let mut pad = super::Dialpad::new("2", None);
        assert!(pad.playing());
        let mut blocks = 0;
        let mut clock = start;
        while let Some(tone) = pad.due(clock) {
            assert_eq!(tone.len(), 320, "one 20 ms block of 8 kHz mono PCM16");
            blocks += 1;
            // Two calls at the same instant must not emit two blocks: that is how
            // the speaker would end up queueing audio faster than real time.
            assert!(pad.due(clock).is_none(), "the clock was not due twice");
            clock += std::time::Duration::from_millis(20);
            assert!(blocks < 400, "the dialpad never finished");
        }
        assert!(!pad.playing());
        // dial tone + gap + digits, five 20 ms blocks each.
        let digits = super::dialpad_digits("2", None).chars().count();
        assert_eq!(blocks, super::DIAL_TONE_BLOCKS + 1 + digits * 5);
        // The point is that nothing slept: the whole sequence is five digits of
        // 20 ms blocks, which would take over a second of real time if `due()`
        // paced on the wall clock. A strict equality on elapsed() was flaky on a
        // loaded machine, so the bound is generous but still orders of magnitude
        // below what a sleeping implementation would cost.
        let took = start.elapsed().as_millis();
        assert!(
            took < 100,
            "pacing is simulated by the test clock, not slept (took {took} ms)"
        );
    }
}

/// Ignore silent G.711 keepalive audio until genuine early media begins.
pub(crate) fn early_audio_audible(samples: &[u8], alaw: bool) -> bool {
    samples.iter().any(|&b| {
        let sample = if alaw { alaw_to_i16(b) } else { ulaw_to_i16(b) };
        i32::from(sample).abs() > 128
    })
}

#[cfg(test)]
#[test]
fn ringback_full_cadence() {
    let mut ring = Ringback::default();
    for i in 0..600 {
        let pcm = ring.next_block();
        assert_eq!(pcm.len(), 320);
        assert_eq!(pcm.iter().any(|&b| b != 0), i % 300 < 100);
    }
    assert!(!early_audio_audible(&[255;160], false));
    assert!(!early_audio_audible(&[213;160], true));
    assert!(early_audio_audible(&[0;160], false));
}
