//! Hayes-compatible AT command-line core, based on the Hayes *Technical Reference for Hayes Modem Users* (2 Nov 1990).
//!
//! This intentionally models a permissive superset for vintage dialers, not every model-specific
//! Hayes firmware extension. The serial transport, PPP link, and OS networking backends are separate.
//! Reference: https://wiki.preterhuman.net/Technical_Reference_For_Hayes_Modem_Users

pub fn available_serial_ports() -> Vec<String> {
    #[cfg(all(feature = "ape", target_os = "linux"))]
    if crate::ape_net::is_windows_host() {
        return crate::modem_windows::available_ports();
    }

    serialport::available_ports()
        .map(|ports| ports.into_iter().map(|port| port.port_name).collect())
        .unwrap_or_default()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ModemAction {
    Dial {
        number: String,
        tone: bool,
        return_to_command: bool,
    },
    Answer,
    HangUp,
    ReturnOnline,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandReply {
    pub bytes: Vec<u8>,
    pub action: Option<ModemAction>,
    /// The complete Hayes command line that triggered this reply, if one just ended.
    pub command: Option<String>,
}

#[derive(Debug, Clone)]
pub struct HayesCommandEngine {
    registers: [u8; 100],
    line: Vec<u8>,
    last_line: Vec<u8>,
    echo: bool,
    // An explicit E0/E1 command takes precedence over dialer auto-detection.
    echo_explicit: bool,
    // A single terminal AT is normal. Require a second consecutive bare
    // serial probe before treating the caller as an echo-sensitive dialer.
    bare_at_pending: bool,
    quiet: bool,
    verbose: bool,
    x_result: u8,
    tone_dial: bool,
    /// Speaker volume as last commanded by `ATL0`-`ATL3`. `None` means the
    /// host never sent one: Windows greys out its speaker slider for modems
    /// that cannot be volume-controlled over the serial port, and a real modem
    /// with no volume command simply runs the speaker at full level.
    speaker_volume: Option<u8>,
    /// Speaker mode as last commanded by `ATM0`-`ATM3`. `None` means never
    /// commanded, which behaves as `M1`: the speaker is open while the call is
    /// being set up and closes once the link is up.
    speaker_mode: Option<u8>,
}

impl Default for HayesCommandEngine {
    fn default() -> Self {
        let mut registers = [0u8; 100];
        for (register, value) in [
            (0, 0),
            (1, 0),
            (2, 43),
            (3, 13),
            (4, 10),
            (5, 8),
            (6, 2),
            (7, 50),
            (8, 2),
            (9, 6),
            (10, 14),
            (11, 95),
            (12, 50),
            (18, 0),
            (25, 5),
            (26, 1),
            (30, 0),
            (36, 7),
            (37, 0),
            (38, 20),
        ] {
            registers[register] = value;
        }
        Self {
            registers,
            line: Vec::with_capacity(128),
            last_line: Vec::new(),
            // Hayes-style command echo lets terminal users see what they type.
            // Dialers that require silent commands can use E0. Online data is
            // handled separately and is never echoed by the command engine.
            echo: true,
            echo_explicit: false,
            bare_at_pending: false,
            quiet: false,
            verbose: true,
            x_result: 4,
            tone_dial: true,
            speaker_volume: None,
            speaker_mode: None,
        }
    }
}

impl HayesCommandEngine {
    pub fn feed_byte(&mut self, byte: u8) -> Option<CommandReply> {
        let mut echoed = Vec::new();
        if byte == self.registers[5] {
            if self.echo {
                echoed.extend_from_slice(&[8, b' ', 8]);
            }
            self.line.pop();
            return (!echoed.is_empty()).then_some(CommandReply {
                bytes: echoed,
                action: None,
                command: None,
            });
        }
        if byte == self.registers[3] {
            if self.echo {
                echoed.push(byte);
                echoed.push(self.registers[4]);
            }
            let mut line = std::mem::take(&mut self.line);
            // XP retries bare AT; Windows 98 instead sends +++ATH and
            // retries ATH if it cannot parse the echoed response. The escape
            // plus hangup is unusual in a terminal, so treat it as a probe
            // immediately. Match only complete, exact serial commands.
            let escaped_hangup = line.eq_ignore_ascii_case(b"+++ATH");
            if (line.eq_ignore_ascii_case(b"AT") || escaped_hangup)
                && !self.echo_explicit && self.echo
            {
                if self.bare_at_pending || escaped_hangup {
                    self.echo = false;
                    self.bare_at_pending = false;
                } else {
                    self.bare_at_pending = true;
                }
            } else {
                self.bare_at_pending = false;
            }
            while line.last().is_some_and(|b| b.is_ascii_whitespace()) {
                line.pop();
            }
            let command = String::from_utf8_lossy(&line).trim().to_string();
            let mut reply = self.execute_line(&line);
            reply.command = Some(command);
            if !echoed.is_empty() {
                // The echoed CRLF already terminates the command line. Suppress the
                // result formatter's leading CRLF in this combined serial response;
                // otherwise strict Windows modem drivers can see an extra blank line
                // and retry `AT` instead of proceeding with initialization.
                let result = if reply
                    .bytes
                    .starts_with(&[self.registers[3], self.registers[4]])
                {
                    &reply.bytes[2..]
                } else {
                    &reply.bytes[..]
                };
                echoed.extend_from_slice(result);
                reply.bytes = echoed;
            }
            return Some(reply);
        }
        if self.echo {
            echoed.push(byte);
        }
        if byte.is_ascii() && !byte.is_ascii_control() {
            if self.line.len() < 512 {
                self.line.push(byte);
            }
        }
        (!echoed.is_empty()).then_some(CommandReply {
            bytes: echoed,
            action: None,
            command: None,
        })
    }

    pub fn execute_line(&mut self, raw: &[u8]) -> CommandReply {
        let line = String::from_utf8_lossy(raw);
        let trimmed = line.trim();
        // A line with no command is not an invalid AT command. Ignore it
        // without a result code or changing the A/ repeat-command buffer.
        // feed_byte handles any separately enabled character echo.
        if trimmed.is_empty() {
            return CommandReply { bytes: Vec::new(), action: None, command: None };
        }
        if trimmed.eq_ignore_ascii_case("A/") {
            let previous = self.last_line.clone();
            return self.execute_line(&previous);
        }
        // Some older dialers prepend the Hayes escape sequence to their
        // initialization string (for example `+++ATE1Q0V1`). Accept that
        // common quirk and execute the AT command that follows the pluses.
        let command_text = trimmed.strip_prefix("+++").unwrap_or(trimmed).trim_start();
        let commands = command_text.as_bytes();
        if commands.len() < 2 || !commands[..2].eq_ignore_ascii_case(b"AT") {
            return self.result(4, None);
        }
        let mut i = 2usize;
        let mut action = None;
        let mut error = false;
        let mut info = Vec::new();
        while i < commands.len() {
            let c = commands[i].to_ascii_uppercase();
            if c.is_ascii_whitespace() || c == b';' {
                i += 1;
                continue;
            }
            match c {
                b'A' => {
                    action = Some(ModemAction::Answer);
                    i += 1;
                }
                b'D' => {
                    let raw_dial = String::from_utf8_lossy(&commands[i + 1..])
                        .trim()
                        .to_string();
                    if raw_dial.is_empty() {
                        error = true;
                    } else {
                        let return_to_command = raw_dial.ends_with(';');
                        let dial = raw_dial.trim_end_matches(';').to_string();
                        let tone = !dial.to_ascii_uppercase().starts_with('P') && self.tone_dial;
                        let number: String = dial
                            .trim_start_matches(['T', 't', 'P', 'p'])
                            .chars()
                            .filter(|ch| !ch.is_ascii_whitespace())
                            .collect();
                        if number.is_empty() {
                            // ATDT; (or ATDP;) is a dial preparation command.
                            // Return to command mode without routing an empty
                            // number to the catch-all PPP profile.
                            action = None;
                            error |= !return_to_command;
                        } else {
                            action = Some(ModemAction::Dial {
                                number,
                                tone,
                                return_to_command,
                            });
                        }
                    }
                    i = commands.len();
                }
                b'E' | b'F' | b'L' | b'M' | b'P' | b'Q' | b'T' | b'V' | b'X' | b'Y' | b'W'
                | b'B' | b'C' | b'N' => {
                    i += 1;
                    let value = read_optional_digit(commands, &mut i).unwrap_or(0);
                    match c {
                        b'E' => {
                            self.echo = value != 0;
                            self.echo_explicit = true;
                            self.bare_at_pending = false;
                        }
                        b'Q' => self.quiet = value != 0,
                        b'V' => self.verbose = value != 0,
                        b'X' => self.x_result = value.min(4),
                        b'T' => self.tone_dial = true,
                        b'P' => self.tone_dial = false,
                        // The dial-up adapter property page drives these: when
                        // its speaker slider is live, Windows sends the level as
                        // an AT command instead of using a host mixer control.
                        b'L' => self.speaker_volume = Some(value.min(3)),
                        b'M' => self.speaker_mode = Some(value.min(3)),
                        _ => {}
                    }
                }
                b'H' => {
                    i += 1;
                    let value = read_optional_digit(commands, &mut i).unwrap_or(0);
                    if value == 0 {
                        action = Some(ModemAction::HangUp);
                    }
                }
                b'O' => {
                    i += 1;
                    let _ = read_optional_digit(commands, &mut i);
                    action = Some(ModemAction::ReturnOnline);
                }
                b'Z' => {
                    i += 1;
                    self.reset();
                    action = Some(ModemAction::HangUp);
                }
                b'I' => {
                    i += 1;
                    let value = read_number(commands, &mut i).unwrap_or(0);
                    // Compatibility identity, not a limit on the actual modem.
                    // Win95 hashes normalized ATI responses to select its built-in
                    // Hayes Optima 288 V.34 + FAX driver (UNIMODEM45B7D789).
                    // ATI8 is a synthetic compatibility token, not a ROM revision.
                    // Keep the first lines stable; even small edits change the ID.
                    info.extend_from_slice(match value {
                        0 => b"28800".as_slice(),
                        2 => b"OK",
                        3 => b"Version 3.5",
                        7 => b"SMO28800\r\nHayes Optima 288 V.34 + FAX",
                        8 => b"KWNVTQJV",
                        _ => b"0",
                    });
                    info.extend_from_slice(b"\r\n");
                }
                b'S' => {
                    i += 1;
                    let Some(register) = read_number(commands, &mut i) else {
                        error = true;
                        break;
                    };
                    if register >= self.registers.len() {
                        error = true;
                        break;
                    }
                    if i < commands.len() && commands[i] == b'?' {
                        i += 1;
                        info.extend_from_slice(self.registers[register].to_string().as_bytes());
                        info.extend_from_slice(b"\r\n");
                    } else if i < commands.len() && commands[i] == b'=' {
                        i += 1;
                        let Some(value) = read_number(commands, &mut i) else {
                            error = true;
                            break;
                        };
                        self.registers[register] = value.min(255) as u8;
                    } else {
                        error = true;
                        break;
                    }
                }
                b'&' => {
                    i += 1;
                    if i >= commands.len() {
                        error = true;
                        break;
                    }
                    let ext = commands[i].to_ascii_uppercase();
                    i += 1;
                    if ext == b'F' {
                        *self = Self::default();
                        action = Some(ModemAction::HangUp);
                    } else if ext == b'W'
                        || ext == b'Y'
                        || ext == b'C'
                        || ext == b'D'
                        || ext == b'K'
                        || ext == b'Q'
                        || ext == b'R'
                        || ext == b'S'
                        || ext == b'G'
                        || ext == b'J'
                        || ext == b'L'
                        || ext == b'O'
                        || ext == b'T'
                        || ext == b'U'
                        || ext == b'X'
                        || ext == b'B'
                    {
                        let _ = read_optional_digit(commands, &mut i);
                    } else if ext == b'Z' {
                        if i < commands.len() && commands[i].is_ascii_digit() {
                            let _ = read_optional_digit(commands, &mut i);
                        }
                    } else {
                        error = true;
                        break;
                    }
                }
                b'+' => {
                    // Common V.250/V.90 initialization strings are accepted permissively so
                    // dialers can configure a broad Hayes-compatible profile without failing.
                    while i < commands.len() && commands[i] != b';' {
                        i += 1;
                    }
                }
                _ => {
                    error = true;
                    break;
                }
            }
        }
        if !trimmed.is_empty() {
            self.last_line = trimmed.as_bytes().to_vec();
        }
        let mut bytes = info;
        if error {
            bytes.extend_from_slice(&self.format_result(4));
            action = None;
        } else if matches!(
            action,
            Some(ModemAction::Dial { .. } | ModemAction::Answer | ModemAction::ReturnOnline)
        ) {
            // The transport reports CONNECT only after its link (PPP or child process) is ready.
        } else if !self.quiet {
            bytes.extend_from_slice(&self.format_result(0));
        }
        CommandReply {
            bytes,
            action,
            command: None,
        }
    }

    pub(crate) fn incoming_ring(&mut self) -> (Vec<u8>, bool) {
        self.registers[1] = self.registers[1].saturating_add(1);
        let autoanswer = self.registers[0] != 0 && self.registers[1] >= self.registers[0];
        (self.format_result(2), autoanswer)
    }

    pub(crate) fn clear_rings(&mut self) {
        self.registers[1] = 0;
    }

    pub(crate) fn incoming_result(&self, code: u8) -> Vec<u8> {
        self.format_result(code)
    }

    pub(crate) fn incoming_connect(&self, baud: u32) -> Vec<u8> {
        self.connect_result(Some(baud))
    }

    pub(crate) fn numeric_results(&self) -> bool { !self.verbose }

    pub(crate) fn connect_result(&self, baud: Option<u32>) -> Vec<u8> {
        if self.quiet { return Vec::new(); }
        if !self.verbose {
            // Numeric CONNECT codes from the original Win95 Hayes driver.
            // Report the known serial (DTE) rate, not the DSP's line rate.
            let code = if self.x_result == 0 { 1 } else { match baud {
                Some(1200) => 5, Some(2400) => 10, Some(4800) => 11,
                Some(9600) => 12, Some(14400) => 13, Some(19200) => 14,
                Some(28800) => 15, Some(56000) => 17, Some(57600) => 18,
                Some(64000) => 19, Some(7200) => 24, Some(12000) => 25,
                Some(16800) => 26, Some(38400) => 28, Some(24000) => 29,
                Some(33600) => 30, Some(115200) => 31, Some(48000) => 32,
                Some(26400) => 34, Some(21600) => 60, Some(20800) => 61,
                Some(41600) => 62, Some(51200) => 63, Some(62400) => 64,
                Some(230400) => 65, Some(76800) => 101, Some(124800) => 102,
                Some(153600) => 103, Some(31200) => 104,
                _ => 1,
            }};
            return self.format_result(code);
        }
        let mut result = vec![self.registers[3], self.registers[4]];
        let text = match baud {
            Some(baud) if self.x_result != 0 => format!("CONNECT {baud}"),
            _ => "CONNECT".to_owned(),
        };
        result.extend_from_slice(text.as_bytes());
        result.extend([self.registers[3], self.registers[4]]);
        result
    }

    pub fn register(&self, index: usize) -> Option<u8> {
        self.registers.get(index).copied()
    }
    pub fn echo_enabled(&self) -> bool {
        self.echo
    }

    fn result(&self, code: u8, action: Option<ModemAction>) -> CommandReply {
        CommandReply {
            bytes: self.format_result(code),
            action,
            command: None,
        }
    }

    fn format_result(&self, code: u8) -> Vec<u8> {
        if self.quiet {
            return Vec::new();
        }
        if self.verbose {
            let text: &[u8] = match code {
                0 => b"OK",
                1 => b"CONNECT 57600",
                2 => b"RING",
                3 => b"NO CARRIER",
                4 => b"ERROR",
                5 => b"CONNECT 1200",
                6 => b"NO DIALTONE",
                7 => b"BUSY",
                8 => b"NO ANSWER",
                _ => b"ERROR",
            };
            let mut out = Vec::from([self.registers[3], self.registers[4]]);
            out.extend_from_slice(text);
            out.push(self.registers[3]);
            out.push(self.registers[4]);
            out
        } else {
            // ATV0 results end in S3 only; no leading CRLF or trailing LF.
            let mut out = code.to_string().into_bytes();
            out.push(self.registers[3]);
            out
        }
    }

    /// Linear gain for the modem speaker, from the last `ATL` command.
    ///
    /// `L0` and `L1` are both low; `L2` and `L3` are medium and high on a Hayes
    /// speaker, and a host that never sent `ATL` gets full volume.
    pub fn speaker_gain(&self) -> f32 {
        match self.speaker_volume {
            None => 1.0,
            Some(0 | 1) => 0.25,
            Some(2) => 0.5,
            _ => 1.0,
        }
    }

    /// Whether the speaker is open given the standard Hayes ATM setting.
    pub fn speaker_audible(&self, established: bool) -> bool {
        speaker_mode_audible(self.speaker_mode, established)
    }

    pub fn speaker_volume_setting(&self) -> Option<u8> {
        self.speaker_volume
    }

    pub fn speaker_mode_setting(&self) -> Option<u8> {
        self.speaker_mode
    }

    fn reset(&mut self) {
        let last_line = std::mem::take(&mut self.last_line);
        *self = Self::default();
        self.last_line = last_line;
    }
}

/// M0 is off, M1 (the default) and M3 play until carrier, and M2
/// stays open. M3 additionally suppresses the locally generated dial digits.
pub(crate) fn speaker_mode_audible(mode: Option<u8>, established: bool) -> bool {
    match mode {
        None | Some(1 | 3) => !established,
        Some(2) => true,
        _ => false,
    }
}

fn read_number(bytes: &[u8], index: &mut usize) -> Option<usize> {
    let start = *index;
    let mut value = 0usize;
    while *index < bytes.len() && bytes[*index].is_ascii_digit() {
        value = value
            .saturating_mul(10)
            .saturating_add((bytes[*index] - b'0') as usize);
        *index += 1;
    }
    (*index > start).then_some(value)
}

fn read_optional_digit(bytes: &[u8], index: &mut usize) -> Option<u8> {
    if *index < bytes.len() && bytes[*index].is_ascii_digit() {
        let value = bytes[*index] - b'0';
        *index += 1;
        Some(value)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(engine: &mut HayesCommandEngine, text: &str) -> CommandReply {
        engine.execute_line(text.as_bytes())
    }

    #[test]
    fn default_at_and_result_format() {
        let mut modem = HayesCommandEngine::default();
        assert!(modem.echo_enabled());
        assert_eq!(run(&mut modem, "AT").bytes, b"\r\nOK\r\n");
        assert!(modem.echo_enabled());
    }

    #[test]
    fn empty_command_is_silent_and_does_not_replace_last_command() {
        let mut modem = HayesCommandEngine::default();
        assert_eq!(run(&mut modem, "ATS0=3").bytes, b"\r\nOK\r\n");
        for line in ["", "   "] {
            let reply = run(&mut modem, line);
            assert!(reply.bytes.is_empty());
            assert_eq!(reply.action, None);
        }
        assert_eq!(run(&mut modem, "A/").bytes, b"\r\nOK\r\n");
        assert_eq!(modem.register(0), Some(3));
        assert_eq!(run(&mut modem, "AT@").bytes, b"\r\nERROR\r\n");
    }

    #[test]
    fn empty_line_echo_depends_on_echo_setting_not_result_mode() {
        let mut modem = HayesCommandEngine::default();
        assert_eq!(modem.feed_byte(b'\r').unwrap().bytes, b"\r\n");
        assert_eq!(modem.feed_byte(b'\r').unwrap().bytes, b"\r\n");
        assert_eq!(run(&mut modem, "ATE0V0").bytes, b"0\r");
        assert!(modem.feed_byte(b'\r').unwrap().bytes.is_empty());
        assert_eq!(run(&mut modem, "ATE1V0").bytes, b"0\r");
        assert_eq!(modem.feed_byte(b'\r').unwrap().bytes, b"\r\n");
        assert_eq!(run(&mut modem, "ATQ1").bytes, b"");
        assert_eq!(modem.feed_byte(b'\r').unwrap().bytes, b"\r\n");
        assert_eq!(run(&mut modem, "ATQ0V1E0").bytes, b"\r\nOK\r\n");
        assert!(modem.feed_byte(b'\r').unwrap().bytes.is_empty());
        assert_eq!(run(&mut modem, "ATS3=59").bytes, b";\nOK;\n");
        assert!(modem.feed_byte(b';').unwrap().bytes.is_empty());
    }

    #[test]
    fn accepts_escape_prefix_before_dialer_initialization() {
        let mut modem = HayesCommandEngine::default();
        let reply = run(&mut modem, "+++ATE1Q0V1");
        assert_eq!(reply.bytes, b"\r\nOK\r\n");
        assert!(modem.echo_enabled());
        assert_eq!(run(&mut modem, "AT").bytes, b"\r\nOK\r\n");
    }

    #[test]
    fn empty_dial_preparation_does_not_start_a_call() {
        let mut modem = HayesCommandEngine::default();
        for command in ["ATDT;", "ATDP;", "ATD;", "ATDT ;", "atdt;"] {
            let reply = run(&mut modem, command);
            assert_eq!(reply.bytes, b"\r\nOK\r\n", "{command}");
            assert_eq!(reply.action, None, "{command}");
        }
        let reply = run(&mut modem, "ATDT");
        assert_eq!(reply.bytes, b"\r\nERROR\r\n");
        assert_eq!(reply.action, None);
        let reply = run(&mut modem, "ATDT3200");
        assert!(reply.bytes.is_empty());
        assert_eq!(
            reply.action,
            Some(ModemAction::Dial {
                number: "3200".into(),
                tone: true,
                return_to_command: false,
            })
        );
    }

    #[test]
    fn parses_dial_number_and_tone_pulse_modes() {
        let mut modem = HayesCommandEngine::default();
        let reply = run(&mut modem, "ATDT9,1-555-0100;");
        assert_eq!(
            reply.action,
            Some(ModemAction::Dial {
                number: "9,1-555-0100".into(),
                tone: true,
                return_to_command: true,
            })
        );
        assert!(
            reply.bytes.is_empty(),
            "CONNECT must wait until a link backend is ready"
        );
        assert_eq!(
            run(&mut modem, "ATDP2").action,
            Some(ModemAction::Dial {
                number: "2".into(),
                tone: false,
                return_to_command: false,
            })
        );
    }

    #[test]
    fn speaker_volume_and_mode_are_kept() {
        let mut modem = HayesCommandEngine::default();
        // Nothing commanded: full volume, speaker open until the link trains.
        assert_eq!(modem.speaker_volume_setting(), None);
        assert_eq!(modem.speaker_gain(), 1.0);
        assert!(modem.speaker_audible(false) && !modem.speaker_audible(true));
        assert_eq!(run(&mut modem, "ATL2").bytes, b"\r\nOK\r\n");
        assert_eq!(modem.speaker_volume_setting(), Some(2));
        assert_eq!(modem.speaker_gain(), 0.5);
        assert_eq!(run(&mut modem, "ATM0").bytes, b"\r\nOK\r\n");
        assert!(!modem.speaker_audible(false) && !modem.speaker_audible(true));
        assert_eq!(run(&mut modem, "ATM1").bytes, b"\r\nOK\r\n");
        assert!(modem.speaker_audible(false) && !modem.speaker_audible(true));
        assert_eq!(run(&mut modem, "ATM2").bytes, b"\r\nOK\r\n");
        assert!(modem.speaker_audible(false) && modem.speaker_audible(true));
        assert_eq!(run(&mut modem, "ATM3").bytes, b"\r\nOK\r\n");
        assert!(modem.speaker_audible(false) && !modem.speaker_audible(true));
        assert_eq!(run(&mut modem, "ATL0").bytes, b"\r\nOK\r\n");
        assert_eq!(modem.speaker_gain(), 0.25, "L0 is low volume");
        assert_eq!(run(&mut modem, "ATL1").bytes, b"\r\nOK\r\n");
        assert_eq!(modem.speaker_gain(), 0.25, "L1 is also low volume");
        assert_eq!(run(&mut modem, "ATM0L0").bytes, b"\r\nOK\r\n");
        assert!(!modem.speaker_audible(false) && !modem.speaker_audible(true));
        // Out-of-range values are clamped rather than rejected: a dialer that
        // sends an unsupported number must not see ERROR in the middle of a call.
        assert_eq!(run(&mut modem, "ATL9").bytes, b"\r\nOK\r\n");
        assert_eq!(modem.speaker_volume_setting(), Some(3));
        run(&mut modem, "ATZ");
        assert_eq!(modem.speaker_volume_setting(), None, "ATZ restores the defaults");
    }

    #[test]
    fn optima_legacy_identification() {
        let mut modem = HayesCommandEngine::default();
        assert_eq!(run(&mut modem, "ATE0Q0V1").bytes, b"\r\nOK\r\n");
        // First-line normalization from the Win95 detection log / documented
        // Unimodem algorithm (US5675831). Verify the intended response checksum
        // without relying on the original driver being installed on the host.
        let mut cleaned = Vec::new();
        for (command, info, normalized) in [
            ("ATI0", "28800", "28800"),
            ("ATI1", "0", ""),
            ("ATI2", "OK", "OK"),
            ("ATI3", "Version 3.5", "Version"),
            ("ATI4", "0", ""),
            ("ATI5", "0", ""),
            ("ATI6", "0", ""),
            ("ATI7", "SMO28800\r\nHayes Optima 288 V.34 + FAX", "SMO28800"),
            ("ATI8", "KWNVTQJV", "KWNVTQJV"),
            ("ATI9", "0", ""),
            ("ATI10", "0", ""),
        ] {
            let reply = run(&mut modem, command);
            assert_eq!(reply.bytes, format!("{info}\r\n\r\nOK\r\n").as_bytes());
            assert_eq!(reply.action, None);
            cleaned.extend_from_slice(normalized.as_bytes());
        }
        let reply = run(&mut modem, "AT%V");
        assert_eq!(reply.bytes, b"\r\nERROR\r\n");
        cleaned.extend_from_slice(b"\r\nERROR");
        fn crc32(bytes: &[u8]) -> u32 {
            let mut crc = !0u32;
            for &byte in bytes {
                crc ^= u32::from(byte);
                for _ in 0..8 {
                    crc = (crc >> 1) ^ (0xedb88320 & (0u32.wrapping_sub(crc & 1)));
                }
            }
            !crc
        }
        // Calibrated against the user's unpatched Windows 95 MODEMDET.TXT.
        assert_eq!(crc32(b"RetroWebHayes-compatiblemodemRETROWE-OK/RETROWE-\r\nERROR"), 0xa2be34b9);
        assert_eq!(crc32(&cleaned), 0x45b7d789);
        // Original Win95 driver initialization must still be accepted.
        assert_eq!(run(&mut modem, "AT&FE0V0W1&C1&D2S95=47").bytes, b"0\r");
        assert_eq!(modem.register(95), Some(47));
    }

    #[test]
    fn updates_and_reads_s_registers() {
        let mut modem = HayesCommandEngine::default();
        assert_eq!(run(&mut modem, "ATS0=3").bytes, b"\r\nOK\r\n");
        assert_eq!(run(&mut modem, "ATS0?").bytes, b"3\r\n\r\nOK\r\n");
        assert_eq!(modem.register(0), Some(3));
    }

    #[test]
    fn echo_quiet_and_numeric_result_modes() {
        let mut modem = HayesCommandEngine::default();
        assert_eq!(run(&mut modem, "ATE0V0").bytes, b"0\r");
        assert_eq!(run(&mut modem, "ATQ1").bytes, Vec::<u8>::new());
        assert_eq!(run(&mut modem, "AT").bytes, Vec::<u8>::new());
    }

    #[test]
    fn win95_numeric_connect_and_status_results() {
        let mut modem = HayesCommandEngine::default();
        assert_eq!(run(&mut modem, "AT&FE0V0W1&C1&D2S95=47").bytes, b"0\r");
        for (rate, expected) in [(115200, b"31\r".as_slice()), (57600, b"18\r"),
                                (56000, b"17\r"), (19200, b"14\r"), (31200, b"104\r")] {
            assert_eq!(modem.connect_result(Some(rate)), expected);
        }
        assert_eq!(modem.connect_result(None), b"1\r"); // generic CONNECT
        assert_eq!(modem.incoming_result(7), b"7\r");
        assert_eq!(modem.incoming_result(3), b"3\r");
        assert_eq!(modem.incoming_ring().0, b"2\r");
        assert_eq!(run(&mut modem, "ATX0").bytes, b"0\r");
        assert_eq!(modem.connect_result(Some(115200)), b"1\r");
        assert_eq!(run(&mut modem, "ATQ1").bytes, b"");
        assert_eq!(modem.connect_result(Some(115200)), b"");
        assert_eq!(modem.incoming_result(3), b"");
        assert_eq!(run(&mut modem, "ATQ0V1X4").bytes, b"\r\nOK\r\n");
        assert_eq!(modem.connect_result(Some(56000)), b"\r\nCONNECT 56000\r\n");
        assert_eq!(modem.connect_result(None), b"\r\nCONNECT\r\n");
    }

    #[test]
    fn completed_command_line_is_exposed_for_runtime_logging() {
        let mut modem = HayesCommandEngine::default();
        let mut completed = None;
        for byte in b"ATD3\r" {
            if let Some(reply) = modem.feed_byte(*byte) {
                if reply.command.is_some() {
                    completed = reply.command;
                }
            }
        }
        assert_eq!(completed.as_deref(), Some("ATD3"));
    }

    fn serial_command(modem: &mut HayesCommandEngine, input: &[u8]) -> Vec<u8> {
        input
            .iter()
            .filter_map(|&byte| modem.feed_byte(byte))
            .flat_map(|reply| reply.bytes)
            .collect()
    }

    #[test]
    fn command_byte_input_uses_s3_and_s5() {
        let mut modem = HayesCommandEngine::default();
        assert_eq!(modem.feed_byte(b'A').unwrap().bytes, b"A");
        assert_eq!(
            serial_command(&mut modem, b"X\x08T\r"),
            b"X\x08 \x08T\r\nOK\r\n"
        );
    }

    #[test]
    fn repeated_bare_at_probes_disable_default_echo_for_retries() {
        let mut modem = HayesCommandEngine::default();
        assert_eq!(serial_command(&mut modem, b"at\r"), b"at\r\nOK\r\n");
        assert!(modem.echo_enabled());
        assert_eq!(serial_command(&mut modem, b"AT\r"), b"AT\r\nOK\r\n");
        assert!(!modem.echo_enabled());
        for _ in 0..3 {
            assert_eq!(serial_command(&mut modem, b"AT\r"), b"\r\nOK\r\n");
        }
        assert_eq!(serial_command(&mut modem, b"ATI0\r"), b"28800\r\n\r\nOK\r\n");
    }

    #[test]
    fn windows_98_escape_hangup_disables_default_echo_for_retries() {
        for probe_first in [false, true] {
            let mut modem = HayesCommandEngine::default();
            if probe_first {
                assert_eq!(serial_command(&mut modem, b"AT\r"), b"AT\r\nOK\r\n");
                assert!(modem.echo_enabled());
            }
            // Echo already emitted while receiving the command cannot be
            // withdrawn, but the very next hangup must be completely silent
            // apart from its result code.
            assert_eq!(serial_command(&mut modem, b"+++aTh\r"), b"+++aTh\r\nOK\r\n");
            assert!(!modem.echo_enabled());
            for _ in 0..5 {
                assert_eq!(serial_command(&mut modem, b"ATH\r"), b"\r\nOK\r\n");
            }
            assert_eq!(serial_command(&mut modem, b"+++ATH\r"), b"\r\nOK\r\n");
            assert_eq!(serial_command(&mut modem, b"ATI0\r"), b"28800\r\n\r\nOK\r\n");
        }
    }

    #[test]
    fn ordinary_hangup_and_explicit_echo_setting_are_preserved() {
        let mut modem = HayesCommandEngine::default();
        for command in [b"ATH\r".as_slice(), b"ATH\r", b"+++ATH0\r"] {
            let mut expected = command.to_vec();
            expected.extend_from_slice(b"\nOK\r\n");
            assert_eq!(serial_command(&mut modem, command), expected);
            assert!(modem.echo_enabled());
        }
        serial_command(&mut modem, b"ATE1\r");
        assert_eq!(serial_command(&mut modem, b"+++ATH\r"), b"+++ATH\r\nOK\r\n");
        assert_eq!(serial_command(&mut modem, b"ATH\r"), b"ATH\r\nOK\r\n");
        assert!(modem.echo_enabled());
        serial_command(&mut modem, b"ATE0\r");
        assert_eq!(serial_command(&mut modem, b"+++ATH\r"), b"\r\nOK\r\n");
        assert!(!modem.echo_enabled());
    }

    #[test]
    fn ordinary_terminal_commands_do_not_disable_default_echo() {
        let mut modem = HayesCommandEngine::default();
        assert_eq!(serial_command(&mut modem, b"ATS0=0\r"), b"ATS0=0\r\nOK\r\n");
        assert!(modem.echo_enabled());
        assert_eq!(serial_command(&mut modem, b"ATDT1\r"), b"ATDT1\r\n");
        assert!(modem.echo_enabled());
        // A terminal user commonly sends AT once, then a compound command.
        assert_eq!(serial_command(&mut modem, b"AT\r"), b"AT\r\nOK\r\n");
        assert!(modem.echo_enabled());
        for &byte in b"AT C1 &C1 &D2" {
            assert_eq!(modem.feed_byte(byte).unwrap().bytes, vec![byte]);
            assert!(modem.echo_enabled());
        }
        assert_eq!(modem.feed_byte(b'\r').unwrap().bytes, b"\r\nOK\r\n");
        assert!(modem.echo_enabled());
        assert_eq!(serial_command(&mut modem, b"AT\r"), b"AT\r\nOK\r\n");
        assert!(modem.echo_enabled());
        assert_eq!(serial_command(&mut modem, b"AT C&\r"), b"AT C&\r\nERROR\r\n");
        assert!(modem.echo_enabled());
        for command in [b"AT \r".as_slice(), b"+++AT\r".as_slice(), b"A/\r".as_slice()] {
            serial_command(&mut modem, command);
            assert!(modem.echo_enabled());
        }
        assert_eq!(serial_command(&mut modem, b"AT\r"), b"AT\r\nOK\r\n");
        assert!(modem.echo_enabled());
    }

    #[test]
    fn serial_echo_can_be_disabled_and_restored() {
        let mut modem = HayesCommandEngine::default();
        assert_eq!(serial_command(&mut modem, b"ATE0\r"), b"ATE0\r\nOK\r\n");
        assert!(!modem.echo_enabled());
        assert_eq!(serial_command(&mut modem, b"AT\r"), b"\r\nOK\r\n");
        assert_eq!(serial_command(&mut modem, b"ATE1\r"), b"\r\nOK\r\n");
        assert!(modem.echo_enabled());
        for _ in 0..3 {
            assert_eq!(serial_command(&mut modem, b"AT\r"), b"AT\r\nOK\r\n");
            assert!(modem.echo_enabled());
        }
    }

    #[test]
    fn reset_restores_echo_and_init_string_can_override_it() {
        let mut modem = HayesCommandEngine::default();
        for reset in [b"ATZ\r".as_slice(), b"AT&F\r".as_slice()] {
            serial_command(&mut modem, b"ATE0\r");
            assert!(!modem.echo_enabled());
            assert_eq!(serial_command(&mut modem, reset), b"\r\nOK\r\n");
            assert!(modem.echo_enabled());
            assert_eq!(serial_command(&mut modem, b"AT\r"), b"AT\r\nOK\r\n");
            assert!(modem.echo_enabled());
            assert_eq!(serial_command(&mut modem, b"AT\r"), b"AT\r\nOK\r\n");
            assert!(!modem.echo_enabled());
        }
        serial_command(&mut modem, b"ATE1\r");
        assert_eq!(serial_command(&mut modem, b"AT&FE0V0\r"), b"AT&FE0V0\r\n0\r");
        assert!(!modem.echo_enabled());
        assert_eq!(serial_command(&mut modem, b"AT\r"), b"0\r");
    }
}
