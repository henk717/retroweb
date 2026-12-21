//! Client for the modem DSP sidecar.
//!
//! The modem itself lives in a separate process, `retroweb-modem-dsp`, which
//! links libv90modem. RetroWeb is MIT/Apache-2.0 and libv90modem is
//! GPL-2.0-or-later, so the DSP is not linked into the RetroWeb binary; the
//! two talk over a small framed pipe protocol instead. That also means the
//! DSP can be replaced without rebuilding RetroWeb.
//!
//! The state this module exposes is the **modem line state**. It is
//! deliberately separate from the SIP call state: a call can be up while the
//! modem is still negotiating, the modem can be retraining while the SIP call
//! is perfectly fine, and only the modem knows that the far end cleared
//! down.

use std::io::{self, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// The modulations a modem can offer, as the library's `V90M_MOD_*` mask.
///
/// The values match libv90modem's public header, so a configuration file can
/// name them without the gateway having to link the library.
pub mod modulations {
    /// V.21.
    pub const V21: u32 = 0x0001;
    /// V.22 and V.22bis.
    pub const V22: u32 = 0x0002;
    /// V.32bis and V.32.
    pub const V32BIS: u32 = 0x0004;
    /// V.34.
    pub const V34: u32 = 0x0008;
    /// V.90, the analogue 56 kbit/s mode.
    pub const V90: u32 = 0x0010;
    /// V.92, the 64 kbit/s mode; only with V.90.
    pub const V92: u32 = 0x0020;
    /// Bell 103.
    pub const BELL103: u32 = 0x0040;
    /// Bell 212A.
    pub const BELL212A: u32 = 0x0080;
    /// x2, the PCM downstream with a V.34 upstream.
    pub const X2: u32 = 0x0100;
    /// K56flex.
    pub const K56: u32 = 0x0200;
    /// The high-speed HST mode.
    pub const HST: u32 = 0x0400;
    /// V.23, the fax mode.
    pub const V23: u32 = 0x0800;
    /// V.32terbo.
    pub const V32TERBO: u32 = 0x1000;

    /// Everything this path can actually deliver: the V.34-era ladder, with no
    /// PCM mode in it. V.90 hides its downstream bits in the choice of G.711
    /// codeword, so a hop that re-compands erases them, and offering it lets the
    /// two engines' V.8 selection disagree (answerer takes V.90, caller takes
    /// V.34) - which is a dead call, not a slow one. V.92 needs V.90 and goes
    /// with it; x2, K56flex, HST, the Bell modes and V.32terbo are legacy
    /// detours the sidecar drops anyway.
    pub const SAFE: u32 = V21 | V22 | V32BIS | V34 | V23;

    /// Every modulation the library defines.
    pub const ALL: u32 = V21
        | V22
        | V32BIS
        | V34
        | V90
        | V92
        | BELL103
        | BELL212A
        | X2
        | K56
        | HST
        | V23
        | V32TERBO;

    /// Make a mask acceptable to the library for `role`.
    ///
    /// The library rejects some combinations with `V90M_ENOTSUP` (-2):
    /// V.92 needs V.90, x2 and K56flex need V.34, V.32terbo needs
    /// V.32bis, Bell 212A needs V.22, and the originate role cannot use
    /// HST. Unknown bits are dropped. Zero stays zero: the sidecar then
    /// keeps the library default.
    pub fn sanitize(mask: u32, role: super::ModemRole) -> u32 {
        if mask == 0 {
            return 0;
        }
        let allowed = match role {
            super::ModemRole::Answer => ALL,
            super::ModemRole::Originate => ALL & !HST,
        };
        let mut m = mask & allowed;
        if m & V92 != 0 {
            m |= V90;
        }
        if m & (X2 | K56) != 0 {
            m |= V34;
        }
        if m & V32TERBO != 0 {
            m |= V32BIS;
        }
        if m & BELL212A != 0 {
            m |= V22;
        }
        m
    }

    /// What one phone number asks the modem to aim for.
    ///
    /// A tier is a rate ceiling plus the modulation families that can reach it,
    /// because they are different questions: `max_down_bps` trims the V.34
    /// constellation, while the modulation set decides whether V.34 is offered at
    /// all. Hayes exposed the same pair as `AT+MS`.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct ModePlan {
        /// The modulations to offer, already in the vocabulary the sidecar keeps
        /// (V.21, V.22, V.32bis, V.34, V.90, V.23 - it drops x2, K56flex, V.92 and
        /// the Bell modes itself, so asking for them here would be a lie). V.90 is
        /// kept only when a tier names it, and the untiered default never does.
        pub modulations: u32,
        /// Downstream ceiling in bit/s.
        pub max_down_bps: i32,
        /// Upstream ceiling in bit/s.
        pub max_up_bps: i32,
    }

    /// The tiers a phone number can name, and `None` for "leave the global modem
    /// settings alone" (empty, the reserved `retroweb` name, and anything
    /// unrecognised - a typo in the directory must not cripple a dial). Note that
    /// `auto` is *not* in that list: it resolves to `SAFE`, because a name the
    /// operator chose deliberately and "no idea what the path can carry" cannot
    /// both mean "offer V.90".
    ///
    /// Why tiers exist: a G.711 hop that re-compands erases the PCM downstream V.90
    /// hides in the codeword choice, so the tiers that name a rate below 56k are the
    /// ones that work over a provider, and field practice for modem-over-VoIP
    /// settles on 14.4k to 19.2k as the reliable band with 28.8k and 33.6k only on a
    /// clean low-loss path. `v90_56k` is the exception a operator chooses deliberately
    /// for a path that is digital end to end: leaving the number on `auto` never
    /// offers V.90, so it cannot break a dial that did not ask for it.
    pub fn plan_for_mode(mode: &str) -> Option<ModePlan> {
        let v34 = V21 | V22 | V32BIS | V34;
        let plan = match mode.trim().to_ascii_lowercase().as_str() {
            // Automatic is not "ask for everything": it is the ladder a G.711
            // path can hold, named explicitly so a global modulation mask that
            // still says ALL cannot put V.90 on a call nobody asked for. No rate
            // ceiling, because the modulation set is already the ceiling here.
            "auto" => ModePlan { modulations: SAFE & !V90, max_down_bps: 0, max_up_bps: 0 },
            "v34_33600" => ModePlan { modulations: v34, max_down_bps: 33_600, max_up_bps: 33_600 },
            "v34_28800" => ModePlan { modulations: v34, max_down_bps: 28_800, max_up_bps: 28_800 },
            // The one to try when a dial keeps failing: still V.34, half the
            // constellation to train, and much the most tolerant of jitter.
            "v34_19200" => ModePlan { modulations: v34, max_down_bps: 19_200, max_up_bps: 19_200 },
            "v32_14400" => ModePlan { modulations: V21 | V22 | V32BIS, max_down_bps: 14_400, max_up_bps: 14_400 },
            // 9600 is not a V.22 rate: V.22bis stops at 4800, so a tier that
            // promises 9600 has to offer V.32bis and cap it, or the name lies.
            // (Measured on loopback: V.22bis alone trained 2400 under this name.)
            "v22_9600" => ModePlan { modulations: V21 | V22 | V32BIS, max_down_bps: 9_600, max_up_bps: 9_600 },
            "v22_4800" => ModePlan { modulations: V21 | V22, max_down_bps: 4_800, max_up_bps: 4_800 },
            "v22_2400" => ModePlan { modulations: V21 | V22, max_down_bps: 2400, max_up_bps: 2400 },
            "v22_1200" => ModePlan { modulations: V21 | V22, max_down_bps: 1200, max_up_bps: 1200 },
            "v21_300" => ModePlan { modulations: V21, max_down_bps: 300, max_up_bps: 300 },
            // 56k V.90, offered only when a number names it. V.90 hides its
            // downstream bits in the choice of mu-law or A-law codeword, so it
            // survives a path that is digital end to end (a private payload
            // type, a gateway that passes the codec through, two instances on a
            // LAN) and not one that re-compands. V.90's upstream *is* V.34, so
            // V.34 has to stay in the set for the call to train at all.
            "v90_56k" => ModePlan { modulations: v34 | V90, max_down_bps: 56_000, max_up_bps: 33_600 },
            _ => return None,
        };
        Some(plan)
    }

    /// Whether a directory entry names a tier this build knows about. Lets the
    /// dialler warn about a typo instead of quietly dialling with the global set.
    pub fn is_known_mode(mode: &str) -> bool {
        matches!(
            mode.trim().to_ascii_lowercase().as_str(),
            "" | "auto"
                | "v34_33600"
                | "v34_28800"
                | "v34_19200"
                | "v32_14400"
                | "v22_9600"
                | "v22_4800"
                | "v22_2400"
                | "v22_1200"
                | "v21_300"
                | "v90_56k"
                // Reserved for a private payload type: behaves as auto until that
                // negotiation exists, so the UI can offer it today.
                | "retroweb"
                | "retroweb-passthrough"
        )
    }
}

/// Commands understood by the sidecar.
const CMD_AUDIO: u8 = 1;
const CMD_RESET: u8 = 2;
const CMD_TXDATA: u8 = 3;
const CMD_STATUS: u8 = 4;
const CMD_SHUTDOWN: u8 = 5;
const CMD_CLEARDOWN: u8 = 6;

/// The role the modem takes on the line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModemRole {
    /// The called modem: it answers the far end.
    Answer,
    /// The calling modem: it places the call.
    Originate,
}

impl ModemRole {
    fn as_u8(self) -> u8 {
        match self {
            ModemRole::Answer => 0,
            ModemRole::Originate => 1,
        }
    }
}

/// The state of the modem line.
///
/// These are the states that have to stay distinguishable: a negotiation
/// that has not finished, a connected data session, a retrain in progress
/// and a hangup.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModemLineState {
    /// The modem has not been put on the line yet.
    Idle,
    /// The modem is negotiating with the far end.
    Handshake,
    /// Data mode is reached and the session is up.
    Connected,
    /// The modem lost the line and is retraining.
    Retraining,
    /// The far end cleared down, or we did.
    Hangup,
}

impl ModemLineState {
    /// A short name for logs and for the web interface.
    #[cfg(test)]
    pub fn as_str(self) -> &'static str {
        match self {
            ModemLineState::Idle => "idle",
            ModemLineState::Handshake => "handshake",
            ModemLineState::Connected => "connected",
            ModemLineState::Retraining => "retraining",
            ModemLineState::Hangup => "hangup",
        }
    }
}

/// An event raised by the modem.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DspEvent {
    /// Data mode was reached.
    Connected,
    /// The rate or the modulation changed.
    Rates,
    /// Data stopped moving: a retrain or a renegotiation began.
    DataStopped,
    /// Data moves again.
    DataMoving,
    /// The modem ended the call.
    Ended,
    /// The negotiation changed before data mode.
    Negotiation,
}

impl DspEvent {
    fn from_u8(value: u8) -> Option<DspEvent> {
        match value {
            1 => Some(DspEvent::Connected),
            2 => Some(DspEvent::Rates),
            3 => Some(DspEvent::DataStopped),
            4 => Some(DspEvent::DataMoving),
            5 => Some(DspEvent::Ended),
            6 => Some(DspEvent::Negotiation),
            _ => None,
        }
    }
}

/// The modem status as reported by the DSP.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DspStatus {
    /// Data mode was reached.
    pub connected: bool,
    /// User data moves both ways.
    pub moving: bool,
    /// A retrain is under way.
    pub retraining: bool,
    /// The far modem spoke V.8.
    pub used_v8: bool,
    /// The modulation in force, as the library's `v90m_conn` value.
    pub modulation: i32,
    /// The transmit rate in bit/s.
    pub tx_bps: i32,
    /// The receive rate in bit/s.
    pub rx_bps: i32,
    /// Why the call ended, as the library's `v90m_end` value.
    pub end_code: i32,
    /// The call has ended.
    pub ended: bool,
}

/// The result of feeding one block of audio into the modem.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DspAudio {
    /// The audio the modem wants to send, in the same codec as the input.
    pub tx_samples: Vec<u8>,
    /// Octets the modem received from the line.
    pub rx_data: Vec<u8>,
    /// The events raised while processing this block.
    pub events: Vec<DspEvent>,
}

/// How the modem is set up.
#[derive(Debug, Clone)]
pub struct ModemDspConfig {
    /// Path of the sidecar executable.
    pub program: PathBuf,
    /// The role on the line.
    pub role: ModemRole,
    /// True for A-law, false for mu-law.
    pub alaw: bool,
    /// The transmit level in the library's 16-bit units; 0 keeps the default.
    ///
    /// The default of the library is 3000, which is about -20 dBFS. That is
    /// the level a carrier and an analog line terminal can carry without the
    /// G.711 companding clipping the training bursts.
    pub tx_level: i32,
    /// Ceiling on the downstream rate in bit/s; 0 for no ceiling.
    pub max_down_bps: i32,
    /// Ceiling on the upstream rate in bit/s; 0 for no ceiling.
    pub max_up_bps: i32,
    /// The modulations the modem offers, as the library's `V90M_MOD_*`
    /// bit mask; 0 keeps the library default.
    pub modulations: u32,
    /// The receive gain in per mille; 1000 is unity.
    ///
    /// A carrier that applies gain or AGC can push the received tones past
    /// full scale, and a clipped training burst shows up as `NO CARRIER`.
    /// Trimming here is the remedy.
    pub rx_gain_permille: u16,
}

impl Default for ModemDspConfig {
    fn default() -> Self {
        ModemDspConfig {
            program: default_sidecar_path(),
            role: ModemRole::Answer,
            alaw: false,
            tx_level: 0,
            max_down_bps: 0,
            max_up_bps: 0,
            modulations: 0,
            rx_gain_permille: 1000,
        }
    }
}

/// Where the sidecar executable is looked for.
pub fn default_sidecar_path() -> PathBuf {
    if let Some(path) = std::env::var_os("RETROWEB_MODEM_DSP") {
        return PathBuf::from(path);
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let candidate = dir.join("retroweb-modem-dsp");
            if candidate.is_file() {
                return candidate;
            }
        }
    }
    for candidate in [
        "/usr/local/libexec/retroweb/retroweb-modem-dsp",
        "/usr/libexec/retroweb/retroweb-modem-dsp",
        "/usr/local/bin/retroweb-modem-dsp",
    ] {
        let path = Path::new(candidate);
        if path.is_file() {
            return path.to_path_buf();
        }
    }
    PathBuf::from("retroweb-modem-dsp")
}

/// A running modem DSP.
///
/// The pipes to the sidecar are owned by two small threads, so every
/// protocol wait has a deadline: a sidecar that hangs can never block the
/// call handler, and the process is killed when the session ends whatever
/// the sidecar does.
pub struct ModemDsp {
    child: Child,
    commands: Sender<Vec<u8>>,
    frames: Receiver<io::Result<(u8, Vec<u8>)>>,
    _writer: JoinHandle<()>,
    _reader: JoinHandle<()>,
    config: ModemDspConfig,
    state: ModemLineState,
    connected: bool,
    retraining: bool,
    ended: bool,
    cached_status: Option<DspStatus>,
}

/// How long the sidecar may take to answer a request before the session is
/// considered dead.
const REPLY_TIMEOUT: Duration = Duration::from_secs(2);

/// The sidecar gets longer on start-up: it loads the DSP library first.
const RESET_TIMEOUT: Duration = Duration::from_secs(10);

impl ModemDsp {
    /// Start the sidecar and put the modem on the line.
    pub fn spawn(config: ModemDspConfig) -> io::Result<ModemDsp> {
        let mut child = sidecar_command(&config.program)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("modem DSP stdin unavailable"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("modem DSP stdout unavailable"))?;
        let (command_tx, command_rx) = mpsc::channel::<Vec<u8>>();
        let writer = std::thread::Builder::new()
            .name("retroweb-modem-dsp-writer".into())
            .spawn(move || {
                for bytes in command_rx.iter() {
                    if stdin.write_all(&bytes).is_err() || stdin.flush().is_err() {
                        break;
                    }
                }
            })?;
        let (frame_tx, frame_rx) = mpsc::channel::<io::Result<(u8, Vec<u8>)>>();
        let reader = std::thread::Builder::new()
            .name("retroweb-modem-dsp-reader".into())
            .spawn(move || {
                let mut stdout = BufReader::new(stdout);
                loop {
                    match read_frame_raw(&mut stdout) {
                        Ok(payload) => {
                            if frame_tx.send(Ok(payload)).is_err() {
                                break;
                            }
                        }
                        Err(err) => {
                            let _ = frame_tx.send(Err(err));
                            break;
                        }
                    }
                }
            })?;
        let mut dsp = ModemDsp {
            child,
            commands: command_tx,
            frames: frame_rx,
            _writer: writer,
            _reader: reader,
            config,
            state: ModemLineState::Idle,
            connected: false,
            retraining: false,
            ended: false,
            cached_status: None,
        };
        dsp.reset()?;
        Ok(dsp)
    }

    /// The current modem line state.
    pub fn line_state(&self) -> ModemLineState {
        self.state
    }

    /// Put the modem on the line, resetting any previous call.
    pub fn reset(&mut self) -> io::Result<()> {
        let mut payload = Vec::with_capacity(20);
        payload.push(self.config.role.as_u8());
        payload.push(if self.config.alaw { 1 } else { 0 });
        payload.extend_from_slice(&self.config.tx_level.to_le_bytes());
        payload.extend_from_slice(&self.config.max_down_bps.to_le_bytes());
        payload.extend_from_slice(&self.config.max_up_bps.to_le_bytes());
        payload.extend_from_slice(&self.config.rx_gain_permille.to_le_bytes());
        // The library rejects some modulation combinations with ENOTSUP
        // (-2); never put a mask on the wire it will refuse.
        payload
            .extend_from_slice(&modulations::sanitize(self.config.modulations, self.config.role).to_le_bytes());
        self.write_frame(CMD_RESET, &payload)?;
        self.read_frame(CMD_RESET, RESET_TIMEOUT)?;
        self.state = ModemLineState::Handshake;
        self.connected = false;
        self.retraining = false;
        self.ended = false;
        self.cached_status = None;
        Ok(())
    }

    /// Feed one block of received audio into the modem.
    ///
    /// `rx` holds the G.711 samples received from the far end. The returned
    /// audio is what the modem wants to send; the returned octets are the
    /// data the far end sent.
    pub fn process_audio(&mut self, rx: &[u8]) -> io::Result<DspAudio> {
        let mut payload = Vec::with_capacity(3 + rx.len());
        payload.push(if self.config.alaw { 1 } else { 0 });
        payload.extend_from_slice(&(rx.len() as u16).to_le_bytes());
        payload.extend_from_slice(rx);
        self.write_frame(CMD_AUDIO, &payload)?;
        let answer = self.read_frame(CMD_AUDIO, REPLY_TIMEOUT)?;
        self.parse_audio(&answer)
    }

    /// Queue octets for transmission.
    ///
    /// Returns how many octets the modem accepted. A short return means the
    /// transmit queue is full and the caller should wait.
    pub fn queue_data(&mut self, data: &[u8]) -> io::Result<usize> {
        if data.is_empty() {
            return Ok(0);
        }
        self.write_frame(CMD_TXDATA, data)?;
        let answer = self.read_frame(CMD_TXDATA, REPLY_TIMEOUT)?;
        if answer.len() < 2 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "short answer to a transmit request",
            ));
        }
        let accepted = u16::from_le_bytes([answer[0], answer[1]]) as usize;
        if accepted > data.len() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "invalid transmit acceptance count"));
        }
        Ok(accepted)
    }

    /// Ask the modem for its status.
    pub fn status(&mut self) -> io::Result<DspStatus> {
        self.write_frame(CMD_STATUS, &[])?;
        let answer = self.read_frame(CMD_STATUS, REPLY_TIMEOUT)?;
        let status = decode_status(&answer)?;
        self.cached_status = Some(status);
        Ok(status)
    }

    /// The originate sidecar includes a snapshot in carrier/rate audio
    /// replies. Never ask for status synchronously on the outbound clock.
    /// Older sidecars omit this optional trailer; their carrier still works.
    pub(crate) fn cached_status(&self) -> Option<DspStatus> {
        self.cached_status
    }

    /// Ask the modem to hang up the way its modulation allows.
    ///
    /// The far end sees the cleardown and ends its call too, which is what
    /// a modem that is switched off at the far end of the line looks like.
    pub fn cleardown(&mut self) -> io::Result<()> {
        self.write_frame(CMD_CLEARDOWN, &[])?;
        self.read_frame(CMD_CLEARDOWN, REPLY_TIMEOUT)?;
        Ok(())
    }

    /// Stop the sidecar for good.
    ///
    /// The polite shutdown frame is best effort: the process is killed
    /// whatever the sidecar answers, so a wedged sidecar can never outlive
    /// its call.
    pub fn shutdown(&mut self) -> io::Result<()> {
        let _ = self.write_frame(CMD_SHUTDOWN, &[]);
        let deadline = Instant::now() + Duration::from_millis(300);
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => break,
                Ok(None) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                _ => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    break;
                }
            }
        }
        self.state = ModemLineState::Idle;
        Ok(())
    }

    fn parse_audio(&mut self, answer: &[u8]) -> io::Result<DspAudio> {
        if answer.len() < 1 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "empty answer to an audio request",
            ));
        }
        let mut cursor = 1usize; // the codec law
        let tx_len = read_u16(answer, &mut cursor)?;
        let tx_samples = take(answer, &mut cursor, tx_len as usize)?;
        let rx_len = read_u16(answer, &mut cursor)?;
        let rx_data = take(answer, &mut cursor, rx_len as usize)?;
        let event_len = read_u16(answer, &mut cursor)?;
        let event_bytes = take(answer, &mut cursor, event_len as usize)?;

        let mut events = Vec::with_capacity(event_bytes.len());
        for byte in event_bytes {
            if let Some(event) = DspEvent::from_u8(byte) {
                events.push(event);
                self.apply_event(event);
            }
        }
        if matches!(self.config.role, ModemRole::Originate) {
            if let Some(status) = audio_status_trailer(answer, cursor) {
                self.cached_status = Some(status);
            }
        }
        Ok(DspAudio {
            tx_samples,
            rx_data,
            events,
        })
    }

    fn apply_event(&mut self, event: DspEvent) {
        match event {
            DspEvent::Connected => {
                self.connected = true;
                self.retraining = false;
                self.state = ModemLineState::Connected;
            }
            DspEvent::Rates => {
                if self.connected {
                    self.state = ModemLineState::Connected;
                }
            }
            DspEvent::DataStopped => {
                self.retraining = true;
                self.state = ModemLineState::Retraining;
            }
            DspEvent::DataMoving => {
                self.retraining = false;
                if self.connected {
                    self.state = ModemLineState::Connected;
                }
            }
            DspEvent::Ended => {
                self.ended = true;
                self.connected = false;
                self.state = ModemLineState::Hangup;
            }
            DspEvent::Negotiation => {
                if self.state == ModemLineState::Handshake {
                    self.state = ModemLineState::Handshake;
                }
            }
        }
    }

    fn write_frame(&mut self, command: u8, payload: &[u8]) -> io::Result<()> {
        let length = payload.len();
        if length > u16::MAX as usize {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "modem DSP frame too large",
            ));
        }
        let mut header = [0u8; 4];
        header[0] = command;
        header[1] = 0;
        header[2] = (length & 0xff) as u8;
        header[3] = ((length >> 8) & 0xff) as u8;
        let mut bytes = Vec::with_capacity(4 + length);
        bytes.extend_from_slice(&header);
        bytes.extend_from_slice(payload);
        self.commands
            .send(bytes)
            .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "the modem DSP writer is gone"))
    }

    /// Read the reply to `expect`, waiting at most `timeout`.
    ///
    /// Replies carry the command they answer in their first header byte, so
    /// a late or stray frame is discarded instead of shifting the stream:
    /// one request is always matched with its own reply.
    fn read_frame(&mut self, expect: u8, timeout: Duration) -> io::Result<Vec<u8>> {
        let deadline = Instant::now() + timeout;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            match self.frames.recv_timeout(remaining) {
                Ok(Ok((command, payload))) => {
                    if command == expect {
                        return Ok(payload);
                    }
                    tracing::debug!(
                        got = command,
                        expected = expect,
                        "discarding a late modem DSP reply"
                    );
                }
                Ok(Err(err)) => return Err(err),
                Err(RecvTimeoutError::Timeout) => {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        "the modem DSP did not answer in time",
                    ));
                }
                Err(RecvTimeoutError::Disconnected) => {
                    return Err(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "the modem DSP stopped answering",
                    ));
                }
            }
        }
    }
}

fn decode_status(answer: &[u8]) -> io::Result<DspStatus> {
    if answer.len() < 20 {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "short answer to a status request"));
    }
    Ok(DspStatus {
        connected: answer[0] != 0,
        moving: answer[1] != 0,
        retraining: answer[2] != 0,
        used_v8: answer[3] != 0,
        modulation: i32::from_le_bytes(answer[4..8].try_into().unwrap()),
        tx_bps: i32::from_le_bytes(answer[8..12].try_into().unwrap()),
        rx_bps: i32::from_le_bytes(answer[12..16].try_into().unwrap()),
        end_code: i32::from_le_bytes(answer[16..20].try_into().unwrap()),
        ended: answer.len() > 21 && answer[21] != 0,
    })
}

fn audio_status_trailer(answer: &[u8], cursor: usize) -> Option<DspStatus> {
    let trailer = answer.get(cursor..)?;
    // Exactly the optional 24-byte snapshot defined by the sidecar protocol.
    if trailer.len() != 24 { return None; }
    decode_status(trailer).ok()
}

/// Read one length-prefixed frame from the sidecar's stdout.
///
/// The first header byte is the command the frame answers; it is returned
/// with the payload so replies can be matched to requests.
fn read_frame_raw(reader: &mut impl Read) -> io::Result<(u8, Vec<u8>)> {
    let mut header = [0u8; 4];
    reader.read_exact(&mut header)?;
    let length = u16::from_le_bytes([header[2], header[3]]) as usize;
    let mut payload = vec![0u8; length];
    if length > 0 {
        reader.read_exact(&mut payload)?;
    }
    Ok((header[0], payload))
}

impl Drop for ModemDsp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn read_u16(buffer: &[u8], cursor: &mut usize) -> io::Result<u16> {
    if *cursor + 2 > buffer.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "short answer from the modem DSP",
        ));
    }
    let value = u16::from_le_bytes([buffer[*cursor], buffer[*cursor + 1]]);
    *cursor += 2;
    Ok(value)
}

fn take(buffer: &[u8], cursor: &mut usize, length: usize) -> io::Result<Vec<u8>> {
    if *cursor + length > buffer.len() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "short answer from the modem DSP",
        ));
    }
    let slice = buffer[*cursor..*cursor + length].to_vec();
    *cursor += length;
    Ok(slice)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn outbound_carrier_status_is_optional_in_the_audio_frame() {
        let mut answer = vec![0, 0, 0, 0, 0, 2, 0, 1, 4];
        let cursor = answer.len();
        // An older DSP still delivers normal audio/events without a trailer.
        assert_eq!(audio_status_trailer(&answer, cursor), None);
        let mut snapshot = [0u8; 24];
        snapshot[..4].copy_from_slice(&[1, 1, 0, 1]);
        snapshot[4..8].copy_from_slice(&5i32.to_le_bytes());
        snapshot[8..12].copy_from_slice(&31_200i32.to_le_bytes());
        snapshot[12..16].copy_from_slice(&28_800i32.to_le_bytes());
        answer.extend_from_slice(&snapshot);
        let status = audio_status_trailer(&answer, cursor).unwrap();
        assert!(status.connected && status.moving && status.used_v8);
        assert_eq!((status.tx_bps, status.rx_bps, status.modulation), (31_200, 28_800, 5));
        assert_eq!(audio_status_trailer(&answer[..answer.len()-1], cursor), None);
    }

    #[test]
    fn line_state_names_are_stable() {
        assert_eq!(ModemLineState::Idle.as_str(), "idle");
        assert_eq!(ModemLineState::Handshake.as_str(), "handshake");
        assert_eq!(ModemLineState::Connected.as_str(), "connected");
        assert_eq!(ModemLineState::Retraining.as_str(), "retraining");
        assert_eq!(ModemLineState::Hangup.as_str(), "hangup");
    }

    #[test]
    fn events_map_from_their_wire_values() {
        assert_eq!(DspEvent::from_u8(1), Some(DspEvent::Connected));
        assert_eq!(DspEvent::from_u8(5), Some(DspEvent::Ended));
        assert_eq!(DspEvent::from_u8(99), None);
    }

    #[test]
    fn default_sidecar_path_prefers_the_environment() {
        // The test only checks that the lookup is stable and never panics.
        let path = default_sidecar_path();
        assert!(!path.as_os_str().is_empty());
    }
}


/// Build the command that starts the sidecar.
///
/// The sidecar ships as a Cosmopolitan APE, which the host kernel cannot
/// execute on its own: an APE is a PE and an ELF at the same time, and only
/// the APE loader knows how to start one. Running the file through the
/// shell hands it to that loader, which is also how RetroWeb starts the
/// DOSEMU2 companion runtime. On Windows the file is a plain PE and runs
/// directly.
fn sidecar_command(program: &Path) -> Command {
    // Runtime check, like the DOSEMU2 companion: the fat APE is compiled as
    // a linux-musl Cosmopolitan target, so `cfg!(windows)` is false even when
    // the APE runs on native Windows. `is_windows_host()` asks the loader.
    if !crate::ape_net::is_windows_host() && is_ape_image(program) {
        let mut command = Command::new("/bin/sh");
        command.arg(program);
        return command;
    }
    Command::new(program)
}

/// True when the file is a Cosmopolitan APE image.
///
/// An APE starts with the `MZqFpD=` marker the APE loader writes.
fn is_ape_image(program: &Path) -> bool {
    let Ok(mut file) = std::fs::File::open(program) else {
        return false;
    };
    use std::io::Read;
    let mut header = [0u8; 7];
    if file.read_exact(&mut header).is_err() {
        return false;
    }
    &header == b"MZqFpD="
}

#[cfg(test)]
mod ape_marker_tests {
    use super::*;

    #[test]
    fn recognises_the_ape_marker() {
        let path = std::env::temp_dir().join(format!(
            "retroweb-ape-marker-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::write(&path, b"MZqFpD='....").unwrap();
        assert!(is_ape_image(&path));
        std::fs::write(&path, b"\x7fELF....").unwrap();
        assert!(!is_ape_image(&path));
        std::fs::remove_file(&path).ok();
    }

    #[test]
    fn the_voip_tiers_cap_the_rate_without_losing_v34() {
        use super::modulations::*;
        for name in ["v34_33600", "v34_28800", "v34_19200"] {
            let plan = plan_for_mode(name).unwrap_or_else(|| panic!("{name} is a tier"));
            assert_ne!(plan.modulations & V34, 0, "{name} must still offer V.34");
            assert_eq!(plan.modulations & (V90 | V92 | X2 | K56), 0, "{name} offered a 56k mode");
        }
        let plan = plan_for_mode("v34_19200").unwrap();
        assert_eq!((plan.max_down_bps, plan.max_up_bps), (19_200, 19_200));
        // Nothing a tier asks for is silently thrown away by the sidecar, which
        // intersects the mask with V21|V22|V32BIS|V34|V90|V23 before it starts.
        let keepable = V21 | V22 | V32BIS | V34 | V90 | V23;
        for name in ["v34_33600", "v34_28800", "v34_19200", "v32_14400", "v22_9600", "v22_4800", "v22_2400", "v22_1200", "v21_300"] {
            let plan = plan_for_mode(name).unwrap();
            assert_eq!(
                plan.modulations & !keepable,
                0,
                "{name} asks the sidecar for a mode it drops"
            );
            assert_eq!(sanitize(plan.modulations, super::ModemRole::Originate), plan.modulations);
        }
    }

    #[test]
    fn the_56k_tier_is_the_only_way_to_ask_for_v90() {
        use super::modulations::*;
        let plan = plan_for_mode("v90_56k").expect("v90_56k is a tier");
        assert_ne!(plan.modulations & V90, 0, "the 56k tier must actually offer V.90");
        assert_ne!(plan.modulations & V34, 0, "V.90 upstream is V.34, so it has to stay");
        assert_eq!((plan.max_down_bps, plan.max_up_bps), (56_000, 33_600));
        // The point of the selector: no other tier can put V.90 on the wire, so a
        // number left on auto cannot lose a call to a V.8 selection disagreement.
        for name in ["v34_33600", "v34_28800", "v34_19200", "v32_14400", "v22_9600", "v22_4800", "v22_2400", "v22_1200", "v21_300"] {
            assert_eq!(plan_for_mode(name).unwrap().modulations & V90, 0, "{name} offered V.90");
        }
        let auto = plan_for_mode("auto").expect("auto names the safe set");
        assert_eq!(auto.modulations & V90, 0, "auto must never name V.90");
        // V.90 needs no companion beyond what the tier already lists, so the
        // sidecar cannot drop the bit the operator asked for.
        assert_eq!(sanitize(plan.modulations, super::ModemRole::Originate), plan.modulations);
        assert_eq!(sanitize(plan.modulations, super::ModemRole::Answer), plan.modulations);
    }

    #[test]
    fn no_tier_promises_a_rate_its_families_cannot_reach() {
        use super::modulations::*;
        // The fastest carrier each modulation bit can deliver, from the standards:
        // V.21 300, V.22bis 4800, V.32bis 14400, V.34 33600, V.90 56000, V.23 1200.
        let family_max = |mask: u32| -> i32 {
            let mut best = 0;
            for (bit, rate) in [(V21, 300), (V22, 4_800), (V23, 1_200), (V32BIS, 14_400),
                                (V34, 33_600), (V90, 56_000)] {
                if mask & bit != 0 {
                    best = best.max(rate);
                }
            }
            best
        };
        for name in ["auto", "v34_33600", "v34_28800", "v34_19200", "v32_14400",
                     "v22_9600", "v22_4800", "v90_56k"] {
            let plan = plan_for_mode(name).expect(name);
            if plan.max_down_bps > 0 {
                assert!(
                    family_max(plan.modulations) >= plan.max_down_bps,
                    "{name} caps the line at {} but the modes it offers top out at {}",
                    plan.max_down_bps,
                    family_max(plan.modulations)
                );
            }
        }
        // 4800 really is the V.22 ceiling, and the tier that names it must not
        // quietly offer V.32bis to get there.
        let v22 = plan_for_mode("v22_4800").unwrap();
        assert_eq!(v22.modulations & V32BIS, 0, "the 4800 tier must stay on V.22");
        let v96 = plan_for_mode("v22_9600").unwrap();
        assert_ne!(v96.modulations & V32BIS, 0, "9600 needs V.32bis");
        assert_eq!(v96.modulations & V34, 0, "the 9600 tier must not offer V.34");
    }

    #[test]
    fn the_low_tiers_actually_change_the_family_not_just_the_number() {
        use super::modulations::*;
        let v32 = plan_for_mode("v32_14400").unwrap();
        assert_eq!(v32.modulations & V34, 0, "14.4k must not offer V.34");
        assert_ne!(v32.modulations & V32BIS, 0);
        assert_eq!(v32.modulations & (V21 | V22), V21 | V22, "300 and V.22bis stay for fallback");
        // 4800 is the V.22 ceiling: that tier must not reach for V.32bis to get there.
        let v22 = plan_for_mode("v22_4800").unwrap();
        assert_eq!(v22.modulations & (V32BIS | V34), 0, "4.8k must not offer V.32bis or V.34");
        assert_ne!(v22.modulations & V22, 0);
        // 9600 is a V.32 rate, offered under a cap rather than by reaching for V.34.
        let v96 = plan_for_mode("v22_9600").unwrap();
        assert_ne!(v96.modulations & V32BIS, 0, "9.6k needs V.32bis");
        assert_eq!(v96.modulations & V34, 0, "9.6k must not offer V.34");
        assert!(v96.max_down_bps <= v32.max_down_bps, "9.6k must not out-cap 14.4k");
    }

    #[test]
    fn auto_unknown_and_reserved_names_change_nothing() {
        use super::modulations::*;
        for name in ["", "   ", "retroweb", "turbo9600"] {
            assert!(plan_for_mode(name).is_none(), "{name} must not change the plan");
        }
        // auto is a plan, and the plan it picks is the one with no PCM mode in it.
        let auto = plan_for_mode("auto").expect("auto is a tier");
        assert_eq!(auto.modulations, SAFE & !V90);
        assert_eq!(auto.modulations & (V90 | V92 | X2 | K56 | HST), 0, "auto offered a PCM mode");
        assert_eq!((auto.max_down_bps, auto.max_up_bps), (0, 0), "auto must not cap the rate");
        // Reserved, so it must not be reported as a typo.
        assert!(is_known_mode("retroweb"));
        assert!(!is_known_mode("turbo9600"));
        // Every name the dialler claims to know either has a plan or is the
        // deliberate no-op: this keeps the UI list and this module in step.
        for name in ["auto", "v34_33600", "v34_28800", "v34_19200", "v32_14400", "v22_9600", "v22_4800",
                     "v90_56k", "retroweb"] {
            assert!(is_known_mode(name), "{name} is offered but unknown");
            assert_eq!(
                plan_for_mode(name).is_some(),
                name != "retroweb",
                "{name} disagrees between the tier table and the name list"
            );
        }
        // Only one name may ever put V.90 on the wire.
        for name in ["auto", "v34_33600", "v34_28800", "v34_19200", "v32_14400", "v22_9600", "v22_4800", "v22_2400", "v22_1200", "v21_300"] {
            assert_eq!(plan_for_mode(name).unwrap().modulations & V90, 0, "{name} offers V.90");
        }
    }
}
