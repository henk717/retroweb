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
    /// commanded, which behaves as `M0`: the speaker is open while the call is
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
            // Windows XP and 9x modem setup probes commonly begin with bare AT
            // and expect a clean result line; start with E0 to avoid echo-driven
            // timing/line-parsing quirks on virtual serial ports.
            echo: false,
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
                        let number = dial
                            .trim_start_matches(['T', 't', 'P', 'p'])
                            .chars()
                            .filter(|ch| !ch.is_ascii_whitespace())
                            .collect();
                        action = Some(ModemAction::Dial {
                            number,
                            tone,
                            return_to_command,
                        });
                    }
                    i = commands.len();
                }
                b'E' | b'F' | b'L' | b'M' | b'P' | b'Q' | b'T' | b'V' | b'X' | b'Y' | b'W'
                | b'B' | b'C' | b'N' => {
                    i += 1;
                    let value = read_optional_digit(commands, &mut i).unwrap_or(0);
                    match c {
                        b'E' => self.echo = value != 0,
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
                    let value = read_optional_digit(commands, &mut i).unwrap_or(0);
                    info.extend_from_slice(match value {
                        0 => b"RetroWeb Hayes-compatible modem".as_slice(),
                        1 => b"RETROWEB-56K",
                        2 => b"OK",
                        3 => b"V.90/V.34",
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
        if self.quiet || !self.verbose { return self.format_result(1); }
        let mut result = vec![self.registers[3], self.registers[4]];
        let text = if self.x_result == 0 { "CONNECT".to_owned() } else { format!("CONNECT {baud}") };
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
            let mut out = Vec::from([self.registers[3], self.registers[4]]);
            out.extend_from_slice(code.to_string().as_bytes());
            out.push(self.registers[3]);
            out.push(self.registers[4]);
            out
        }
    }

    /// Linear gain for the modem speaker, from the last `ATL` command.
    ///
    /// `L0` mutes, `L1`-`L3` are the low/medium/high steps of a real Hayes
    /// speaker, and a host that never sent `ATL` gets full volume.
    pub fn speaker_gain(&self) -> f32 {
        match self.speaker_volume {
            None => 1.0,
            Some(0) => 0.0,
            Some(1) => 0.25,
            Some(2) => 0.5,
            _ => 1.0,
        }
    }

    /// Whether the speaker is still open at `moment`, given `ATM`.
    ///
    /// `M0` (and no command) keeps the speaker open until the link trains,
    /// `M1` keeps it open for the whole call, `M2` always mutes it, and `M3` is
    /// the "off during dial, on once connected" inversion some dialers use.
    /// `established` means carrier has been detected and the modems are in
    /// data mode.
    pub fn speaker_audible(&self, established: bool) -> bool {
        match self.speaker_mode {
            None | Some(0) | Some(3) => !established,
            Some(1) => true,
            _ => false,
        }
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
        assert!(!modem.echo_enabled());
        assert_eq!(run(&mut modem, "AT").bytes, b"\r\nOK\r\n");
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
        assert!(modem.feed_byte(b'\r').unwrap().bytes.is_empty());
        assert!(modem.feed_byte(b'\r').unwrap().bytes.is_empty());
        assert_eq!(run(&mut modem, "ATE1V0").bytes, b"\r\n0\r\n");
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
        assert_eq!(run(&mut modem, "ATM2").bytes, b"\r\nOK\r\n");
        assert!(!modem.speaker_audible(false), "M2 must always mute");
        assert_eq!(run(&mut modem, "ATM1").bytes, b"\r\nOK\r\n");
        assert!(modem.speaker_audible(true), "M1 stays open through data mode");
        assert_eq!(run(&mut modem, "ATL0").bytes, b"\r\nOK\r\n");
        assert_eq!(modem.speaker_gain(), 0.0, "L0 mutes the speaker");
        // Out-of-range values are clamped rather than rejected: a dialer that
        // sends an unsupported number must not see ERROR in the middle of a call.
        assert_eq!(run(&mut modem, "ATL9").bytes, b"\r\nOK\r\n");
        assert_eq!(modem.speaker_volume_setting(), Some(3));
        run(&mut modem, "ATZ");
        assert_eq!(modem.speaker_volume_setting(), None, "ATZ restores the defaults");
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
        assert_eq!(run(&mut modem, "ATE0V0").bytes, b"\r\n0\r\n");
        assert_eq!(run(&mut modem, "ATQ1").bytes, Vec::<u8>::new());
        assert_eq!(run(&mut modem, "AT").bytes, Vec::<u8>::new());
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

    #[test]
    fn command_byte_input_uses_s3_and_s5() {
        let mut modem = HayesCommandEngine::default();
        let mut response = Vec::new();
        for b in b"AT\r" {
            if let Some(r) = modem.feed_byte(*b) {
                response.extend(r.bytes);
            }
        }
        assert_eq!(response, b"\r\nOK\r\n");
    }
}
