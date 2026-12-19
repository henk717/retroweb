//! End to end test of the modem DSP over the G.711 media path.
//!
//! Two sidecars are started and joined by a four-wire line: whatever one
//! sends, the other hears one sample later, in G.711 codewords, exactly as a
//! SIP carrier would carry it. Once the modems have negotiated, octets
//! written into one end's transmit queue have to come out of the other end's
//! receive queue.
//!
//! This is the test that proves the gateway carries real dial-up modem audio
//! and real dial-up modem data, without a telephone line.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use retroweb_sip_verify::modem_dsp::{modulations, DspEvent, ModemDsp, ModemDspConfig, ModemLineState, ModemRole};

fn sidecar_path() -> Option<PathBuf> {
    if let Some(path) = std::env::var_os("RETROWEB_MODEM_DSP") {
        let path = PathBuf::from(path);
        return if path.is_file() { Some(path) } else { None };
    }
    let candidate = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../third_party/modem-dsp-runtime/retroweb-modem-dsp.com");
    if candidate.is_file() {
        return Some(candidate);
    }
    let candidate = PathBuf::from("../modem-dsp/retroweb-modem-dsp");
    if candidate.is_file() {
        return Some(candidate);
    }
    let candidate = PathBuf::from("./target/debug/retroweb-modem-dsp");
    if candidate.is_file() {
        return Some(candidate);
    }
    None
}

/// The line: one modem calls the other.
struct Line {
    caller: ModemDsp,
    answerer: ModemDsp,
    /// What the answerer wants to send, waiting for the next round.
    pending: Vec<u8>,
    block: usize,
}

impl Line {
    fn new(caller: ModemDsp, answerer: ModemDsp, block: usize) -> Line {
        Line {
            caller,
            answerer,
            pending: vec![0u8; block],
            block,
        }
    }

    /// Run the line for `samples` samples of line time.
    ///
    /// Returns the octets each end received.
    fn run(
        &mut self,
        samples: usize,
        caller_text: &[u8],
        answerer_text: &[u8],
        on_event: &mut dyn FnMut(&str, DspEvent),
    ) -> (Vec<u8>, Vec<u8>) {
        let mut caller_rx = Vec::new();
        let mut answerer_rx = Vec::new();
        let mut sent_caller = false;
        let mut sent_answerer = false;
        let mut rounds = samples / self.block;

        while rounds > 0 {
            rounds -= 1;
            let a = match self.caller.process_audio(&self.pending) {
                Ok(result) => result,
                Err(err) => panic!("the calling modem failed: {err}"),
            };
            let b = match self.answerer.process_audio(&a.tx_samples) {
                Ok(result) => result,
                Err(err) => panic!("the answering modem failed: {err}"),
            };
            for event in &a.events {
                on_event("caller", *event);
            }
            for event in &b.events {
                on_event("answerer", *event);
            }
            caller_rx.extend_from_slice(&a.rx_data);
            answerer_rx.extend_from_slice(&b.rx_data);
            self.pending = b.tx_samples;

            // Send the test payload once the modems are in data mode.
            if !sent_caller && !caller_text.is_empty() && self.caller.line_state() == ModemLineState::Connected {
                let _ = self.caller.queue_data(caller_text);
                sent_caller = true;
            }
            if !sent_answerer && !answerer_text.is_empty() && self.answerer.line_state() == ModemLineState::Connected {
                let _ = self.answerer.queue_data(answerer_text);
                sent_answerer = true;
            }
            // Once the payload has been handed over, keep the line alive long
            // enough for it to arrive.
            if sent_caller && sent_answerer && caller_rx.len() >= caller_text.len()
                && answerer_rx.len() >= answerer_text.len()
            {
                break;
            }
        }
        (caller_rx, answerer_rx)
    }
}

fn spawn(role: ModemRole, mods: u32) -> ModemDsp {
    let path = sidecar_path().expect(
        "the modem DSP sidecar is not built; run `bash build-ape.sh --release` first",
    );
    let config = ModemDspConfig {
        program: path,
        role,
        alaw: false,
        tx_level: 0,
        max_down_bps: 0,
        max_up_bps: 0,
        modulations: mods,
        rx_gain_permille: 1000,
    };
    ModemDsp::spawn(config).expect("the modem DSP sidecar did not start")
}

#[test]
fn two_modems_carry_data_over_the_g711_line() {
    let Some(_) = sidecar_path() else {
        panic!("the modem DSP sidecar is not built");
    };
    let caller_text = b"dialup gateway hello from the caller";
    let answerer_text = b"and hello from the answering modem";

    let caller = spawn(ModemRole::Originate, modulations::V34 | modulations::V22);
    let answerer = spawn(ModemRole::Answer, modulations::V34 | modulations::V22);
    let mut line = Line::new(caller, answerer, 1);

    let started = Instant::now();
    let mut events = Vec::new();
    let (caller_rx, answerer_rx) = line.run(
        8000 * 30,
        caller_text,
        answerer_text,
        &mut |who, event| events.push(format!("{who} {event:?}")),
    );
    println!(
        "line ran for {:.1} s of line time in {:.1} s of wall time",
        30.0,
        started.elapsed().as_secs_f64()
    );
    println!("events: {events:?}");
    println!(
        "caller received {:?}",
        String::from_utf8_lossy(&caller_rx)
    );
    println!(
        "answerer received {:?}",
        String::from_utf8_lossy(&answerer_rx)
    );

    let caller_text = String::from_utf8_lossy(&caller_rx).to_string();
    let answerer_text = String::from_utf8_lossy(&answerer_rx).to_string();
    assert!(
        answerer_text.contains("hello from the caller"),
        "the answering modem did not receive the caller's octets: {answerer_text:?}"
    );
    assert!(
        caller_text.contains("hello from the answering modem"),
        "the calling modem did not receive the answerer's octets: {caller_text:?}"
    );
}

#[test]
fn the_modem_reports_its_line_state() {
    let caller = spawn(ModemRole::Originate, modulations::V34 | modulations::V22);
    let answerer = spawn(ModemRole::Answer, modulations::V34 | modulations::V22);
    let mut line = Line::new(caller, answerer, 1);

    // The line state starts in the handshake.
    assert_eq!(line.caller.line_state(), retroweb_sip_verify::modem_dsp::ModemLineState::Handshake);
    assert_eq!(
        line.answerer.line_state(),
        retroweb_sip_verify::modem_dsp::ModemLineState::Handshake
    );

    // Feed silence and watch the state machine move on.
    let mut saw_connected = false;
    line.run(
        8000 * 10,
        &[],
        &[],
        &mut |who, event| {
            if event == DspEvent::Connected {
                println!("{who} reached data mode");
                saw_connected = true;
            }
        },
    );
    let status = line.caller.status().unwrap();
    println!(
        "caller status: connected={} moving={} modulation={} tx={} rx={}",
        status.connected, status.moving, status.modulation, status.tx_bps, status.rx_bps
    );
    assert!(
        saw_connected || status.connected,
        "the modem never reported that it reached data mode"
    );
    assert_ne!(
        line.caller.line_state(),
        retroweb_sip_verify::modem_dsp::ModemLineState::Idle
    );
}

#[test]
fn a_hung_up_modem_reports_the_hangup() {
    let caller = spawn(ModemRole::Originate, modulations::V34 | modulations::V22);
    let answerer = spawn(ModemRole::Answer, modulations::V34 | modulations::V22);
    let mut line = Line::new(caller, answerer, 1);
    line.run(8000 * 20, &[], &[], &mut |_, _| {});
    assert!(line.caller.line_state() == ModemLineState::Connected, "the modems never connected");

    // The modem hangs up the way its modulation allows, and the far end sees
    // the call end.
    line.caller.cleardown().unwrap();
    let mut ended = false;
    line.run(8000 * 5, &[], &[], &mut |who, event| {
        if event == DspEvent::Ended {
            println!("{who} saw the line end");
            ended = true;
        }
    });
    let status = line.caller.status().unwrap();
    println!(
        "caller status after the clear down: connected={} ended={} end_code={}",
        status.connected, status.ended, status.end_code
    );
    assert!(
        ended || status.ended,
        "the modem never reported that the call ended"
    );
    assert_eq!(
        line.caller.line_state(),
        retroweb_sip_verify::modem_dsp::ModemLineState::Hangup
    );
}

#[test]
fn the_sidecar_answers_a_status_request() {
    let mut caller = spawn(ModemRole::Originate, modulations::V34 | modulations::V22);
    let status = caller.status().unwrap();
    assert!(!status.connected);
    assert!(!status.ended);
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        let status = caller.status().unwrap();
        if status.connected {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}
