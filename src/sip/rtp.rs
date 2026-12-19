//! RTP packet handling for the dial-up modem media path.
//!
//! Dial-up modem audio is 8 kHz G.711 carried in 20 ms RTP packets, which is
//! exactly what a SIP user agent on an analog line (a Linksys PAP2T-NA, for
//! example) produces. Only the fixed-header RTP profile with a single G.711
//! payload is supported; that is all a modem gateway needs and it keeps the
//! media path free of codec negotiation surprises.

use std::collections::VecDeque;

/// RTP header size including the CSRC list.
pub const RTP_HEADER_LEN: usize = 12;

/// A decoded RTP packet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RtpPacket {
    pub version: u8,
    pub padding: bool,
    pub marker: bool,
    pub payload_type: u8,
    pub sequence: u16,
    pub timestamp: u32,
    pub ssrc: u32,
    pub payload: Vec<u8>,
}

/// Errors from RTP parsing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RtpError {
    TooShort,
    BadVersion,
}

impl RtpPacket {
    /// Parse an RTP packet.
    pub fn parse(raw: &[u8]) -> Result<RtpPacket, RtpError> {
        if raw.len() < RTP_HEADER_LEN {
            return Err(RtpError::TooShort);
        }
        let version = raw[0] >> 6;
        if version != 2 {
            return Err(RtpError::BadVersion);
        }
        let padding = raw[0] & 0x20 != 0;
        let extension = raw[0] & 0x10 != 0;
        let csrc_count = (raw[0] & 0x0f) as usize;
        let marker = raw[1] & 0x80 != 0;
        let payload_type = raw[1] & 0x7f;
        let sequence = u16::from_be_bytes([raw[2], raw[3]]);
        let timestamp = u32::from_be_bytes([raw[4], raw[5], raw[6], raw[7]]);
        let ssrc = u32::from_be_bytes([raw[8], raw[9], raw[10], raw[11]]);
        let mut offset = RTP_HEADER_LEN + csrc_count * 4;
        if extension {
            if raw.len() < offset + 4 {
                return Err(RtpError::TooShort);
            }
            let ext_words =
                u16::from_be_bytes([raw[offset + 2], raw[offset + 3]]) as usize;
            offset += 4 + ext_words * 4;
        }
        if offset > raw.len() {
            return Err(RtpError::TooShort);
        }
        let mut payload = raw[offset..].to_vec();
        if padding {
            if let Some(&pad) = payload.last() {
                let pad = pad as usize;
                if pad > 0 && pad <= payload.len() {
                    payload.truncate(payload.len() - pad);
                }
            }
        }
        Ok(RtpPacket {
            version,
            padding,
            marker,
            payload_type,
            sequence,
            timestamp,
            ssrc,
            payload,
        })
    }

    /// Serialise the packet.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(RTP_HEADER_LEN + self.payload.len());
        out.push((self.version << 6) | (if self.padding { 0x20 } else { 0 }));
        out.push(if self.marker { 0x80 } else { 0 } | (self.payload_type & 0x7f));
        out.extend_from_slice(&self.sequence.to_be_bytes());
        out.extend_from_slice(&self.timestamp.to_be_bytes());
        out.extend_from_slice(&self.ssrc.to_be_bytes());
        out.extend_from_slice(&self.payload);
        out
    }
}

/// Build a G.711 RTP packet.
pub fn build_g711(
    payload_type: u8,
    sequence: u16,
    timestamp: u32,
    ssrc: u32,
    marker: bool,
    samples: &[u8],
) -> Vec<u8> {
    RtpPacket {
        version: 2,
        padding: false,
        marker,
        payload_type,
        sequence,
        timestamp,
        ssrc,
        payload: samples.to_vec(),
    }
    .to_bytes()
}

/// A small reordering jitter buffer for inbound RTP.
///
/// Modem tones are extremely sensitive to reordering and to jitter: a packet
/// that arrives late has to be inserted in the right place, and a gap has to
/// be filled with silence rather than skipped, otherwise the modem DSP sees
/// a discontinuity and drops the call.
#[derive(Debug)]
pub struct JitterBuffer {
    packets: VecDeque<(u16, Vec<u8>)>,
    capacity: usize,
    next_sequence: Option<u16>,
    ssrc: Option<u32>,
    /// Startup reserve, in 20 ms blocks for timed modem playout.
    /// Once the clock starts it can spend that reserve on delayed arrivals.
    prefetch: usize,
    /// G.711 bytes left over when packet boundaries and DSP blocks differ.
    remainder: VecDeque<u8>,
    /// Packets accepted into the buffer: how much audio the leg really got. A
    /// provider that answers the signalling but sends no RTP shows up here as
    /// zero, which is a different failure from a handshake that does not train.
    accepted: u64,
    /// Packets rejected because the cursor had already passed them.
    dropped_late: u64,
    /// Packets discarded to stay inside `capacity`.
    dropped_overflow: u64,
    /// Deeped the buffer ever got, in packets: how much delay the path cost us.
    max_depth: usize,
    min_payload: usize,
    max_payload: usize,
    duplicates: u64,
    foreign_ssrc: u64,
    skipped_sequences: u64,
    max_forward_jump: u16,
    max_late_distance: u16,
    max_queued_samples: usize,
    replacement: Vec<RtpPacket>,
    gap_wait: usize,
    gap_wait_total: usize,
    stream_resets: u64,
    reset_discarded_samples: u64,
}

impl JitterBuffer {
    /// Create a jitter buffer that holds up to `capacity` packets.
    pub fn new(capacity: usize) -> JitterBuffer {
        JitterBuffer {
            packets: VecDeque::new(),
            capacity: capacity.max(1),
            next_sequence: None,
            ssrc: None,
            prefetch: 0,
            remainder: VecDeque::new(),
            accepted: 0,
            dropped_late: 0,
            dropped_overflow: 0,
            max_depth: 0,
            min_payload: usize::MAX,
            max_payload: 0,
            duplicates: 0,
            foreign_ssrc: 0,
            skipped_sequences: 0,
            max_forward_jump: 0,
            max_late_distance: 0,
            max_queued_samples: 0,
            replacement: Vec::new(),
            gap_wait: 0,
            gap_wait_total: 0,
            stream_resets: 0,
            reset_discarded_samples: 0,
        }
    }

    /// Create a buffer that holds `prefetch` packets (20 ms each) before it
    /// starts handing audio to the modem. `prefetch` 0 behaves like `new`.
    pub fn with_prefetch(capacity: usize, prefetch: usize) -> JitterBuffer {
        let mut buffer = JitterBuffer::new(capacity);
        buffer.prefetch = prefetch;
        // Holding delay back needs room for it, or the deepest bursts are
        // thrown away by the overflow rule instead of absorbed.
        buffer.capacity = buffer.capacity.max(prefetch + 4);
        buffer
    }

    /// True once enough packets are buffered to start playing them out.
    #[cfg(test)]
    pub fn ready(&self) -> bool {
        !self.packets.is_empty() && (self.next_sequence.is_some() || self.packets.len() >= self.prefetch)
    }

    /// The standing delay the buffer is asked to hold, in packets.
    pub fn prefetch(&self) -> usize {
        self.prefetch
    }

    /// Media quality counters, for one INFO line per call: reliability has to
    /// be measured, not assumed.
    /// (accepted, dropped_late, dropped_overflow, deepest backlog).
    pub fn quality(&self) -> (u64, u64, u64, usize) {
        (
            self.accepted,
            self.dropped_late,
            self.dropped_overflow,
            self.max_depth,
        )
    }

    /// Push a received packet. Returns true when the packet was accepted.
    pub fn push(&mut self, packet: &RtpPacket) -> bool {
        if let Some(ssrc) = self.ssrc {
            if ssrc != packet.ssrc {
                self.foreign_ssrc += 1;
                return self.consider_replacement(packet);
            }
        } else {
            self.ssrc = Some(packet.ssrc);
        }
        self.min_payload = self.min_payload.min(packet.payload.len());
        self.max_payload = self.max_payload.max(packet.payload.len());
        let sequence = packet.sequence;
        if let Some(next) = self.next_sequence {
            // Drop packets that are already behind the play-out cursor. The
            // distance is measured forward, so a packet that is more than
            // half the sequence space ahead of the cursor counts as late.
            let ahead = sequence.wrapping_sub(next);
            if ahead >= 0x8000 {
                self.dropped_late += 1;
                let distance = next.wrapping_sub(sequence);
                self.max_late_distance = self.max_late_distance.max(distance);
                if distance > 512 { return self.consider_replacement(packet); }
                return false;
            }
        }
        if self
            .packets
            .iter()
            .any(|(seq, _)| *seq == sequence)
        {
            self.duplicates += 1;
            return false;
        }
        self.replacement.clear();
        // Insert keeping the sequence order. A packet belongs in front of the
        // first buffered packet whose sequence is ahead of it.
        let position = self
            .packets
            .iter()
            .position(|(seq, _)| {
                let distance = seq.wrapping_sub(sequence);
                distance > 0 && distance < 0x8000
            })
            .unwrap_or(self.packets.len());
        self.packets.insert(position, (sequence, packet.payload.clone()));
        while self.packets.len() > self.capacity {
            self.packets.pop_front();
            self.dropped_overflow += 1;
        }
        self.max_depth = self.max_depth.max(self.packets.len());
        self.accepted += 1;
        self.max_queued_samples = self.max_queued_samples.max(self.queued_samples());
        true
    }

    /// Confirm a replacement stream before changing the playout epoch.
    /// Retain the probation packets so their audio is not lost.
    pub fn reset_stream(&mut self) {
        self.reset_discarded_samples += self.queued_samples() as u64;
        self.packets.clear();
        self.remainder.clear();
        self.next_sequence = None;
        self.ssrc = None;
        self.replacement.clear();
        self.gap_wait = 0;
        self.stream_resets += 1;
    }

    fn consider_replacement(&mut self, packet: &RtpPacket) -> bool {
        if packet.payload.is_empty() { return false; }
        let continuous = self.replacement.last().is_some_and(|last| {
            last.ssrc == packet.ssrc
                && last.payload_type == packet.payload_type
                && last.sequence.wrapping_add(1) == packet.sequence
                && last.timestamp.wrapping_add(last.payload.len() as u32) == packet.timestamp
        });
        if !continuous { self.replacement.clear(); }
        self.replacement.push(packet.clone());
        if self.replacement.len() < 3 { return false; }
        let confirmed = std::mem::take(&mut self.replacement);
        self.reset_stream();
        for candidate in confirmed { self.push(&candidate); }
        true
    }

    /// Pop the next packet's payload, if one is ready.
    ///
    /// The caller drives the playout clock. Only gate the first packet.
    #[cfg(test)]
    pub fn pop(&mut self) -> Option<Vec<u8>> {
        if !self.ready() {
            return None;
        }
        self.take_packet()
    }

    /// One G.711 byte is one sample. Gate on audio duration, not the
    /// gateway's packet count (10, 20 and 30 ms are all common).
    pub fn queued_samples(&self) -> usize {
        self.remainder.len() + self.packets.iter().map(|(_, p)| p.len()).sum::<usize>()
    }

    /// Once per 20 ms modem tick, defer a blocked frame for late RTP.
    /// Never spend more than 40 ms per gap or 80 ms over the call.
    pub fn pop_modem_frame(&mut self, size: usize) -> Option<Vec<u8>> {
        let mut available = self.remainder.len();
        let mut expected = self.next_sequence;
        let mut gap = false;
        if expected.is_some() {
            for (seq, payload) in &self.packets {
                if available >= size { break; }
                if expected != Some(*seq) { gap = true; break; }
                available += payload.len();
                expected = Some(seq.wrapping_add(1));
            }
        }
        if gap && self.gap_wait < 2 && self.gap_wait_total < 4 {
            self.gap_wait += 1;
            self.gap_wait_total += 1;
            return None;
        }
        let frame = self.pop_frame(size);
        if frame.is_some() || !gap { self.gap_wait = 0; }
        frame
    }

    pub fn pop_frame(&mut self, size: usize) -> Option<Vec<u8>> {
        // The first block is consumed immediately, so it does not count
        // toward the reserve. After startup, release one complete block
        // per tick even if no new packet arrived. Do not invent samples.
        let reserve = if self.next_sequence.is_none() { self.prefetch } else { 0 };
        if size == 0 || self.queued_samples() < size.saturating_mul(reserve.saturating_add(1)) {
            return None;
        }
        if self.remainder.is_empty()
            && self.packets.front().is_some_and(|(_, p)| p.len() == size)
        {
            return self.take_packet();
        }
        while self.remainder.len() < size {
            let bytes = self.take_packet()?;
            self.remainder.extend(bytes);
        }
        Some(self.remainder.drain(..size).collect())
    }

    fn take_packet(&mut self) -> Option<Vec<u8>> {
        let (sequence, payload) = self.packets.pop_front()?;
        if let Some(next) = self.next_sequence {
            let gap = sequence.wrapping_sub(next);
            if gap < 0x8000 {
                self.skipped_sequences += u64::from(gap);
                self.max_forward_jump = self.max_forward_jump.max(gap);
            }
        }
        self.next_sequence = Some(sequence.wrapping_add(1));
        Some(payload)
    }

    pub fn diagnostics(&self) -> String {
        format!("rtp_min_payload={} rtp_max_payload={} rtp_duplicates={} rtp_foreign_ssrc={} rtp_skipped_sequences={} rtp_max_forward_jump={} rtp_max_late_distance={} rtp_peak_samples={} rtp_current_samples={} rtp_gap_wait_ticks={} rtp_stream_resets={} rtp_reset_discarded_samples={}",
            if self.min_payload == usize::MAX { 0 } else { self.min_payload },
            self.max_payload, self.duplicates, self.foreign_ssrc,
            self.skipped_sequences, self.max_forward_jump, self.max_late_distance,
            self.max_queued_samples, self.queued_samples(), self.gap_wait_total, self.stream_resets, self.reset_discarded_samples)
    }

    /// Number of packets currently held.
    pub fn len(&self) -> usize {
        self.packets.len()
    }

}

#[cfg(test)]
mod tests {
    use super::*;

    fn gap_packet(b: &mut JitterBuffer, seq: u16, len: usize) {
        let raw = build_g711(0, seq, seq as u32 * 160, 7, false, &vec![seq as u8; len]);
        assert!(b.push(&RtpPacket::parse(&raw).unwrap()));
    }
    #[test]
    fn modem_gap_recovers_late_audio() {
        let mut b = JitterBuffer::new(12);
        gap_packet(&mut b, 1, 160);
        assert_eq!(b.pop_modem_frame(160).unwrap(), vec![1;160]);
        gap_packet(&mut b, 3, 160);
        assert!(b.pop_modem_frame(160).is_none());
        gap_packet(&mut b, 2, 160);
        assert_eq!(b.pop_modem_frame(160).unwrap(), vec![2;160]);
        assert_eq!(b.pop_modem_frame(160).unwrap(), vec![3;160]);
        assert_eq!(b.skipped_sequences, 0);
    }
    #[test]
    fn modem_gap_loss_is_bounded() {
        let mut b = JitterBuffer::new(12);
        gap_packet(&mut b, 1, 160); b.pop_modem_frame(160).unwrap();
        gap_packet(&mut b, 3, 160);
        for _ in 0..2 { assert!(b.pop_modem_frame(160).is_none()); }
        assert_eq!(b.pop_modem_frame(160).unwrap(), vec![3;160]);
        assert_eq!(b.skipped_sequences, 1);
    }
    #[test]
    fn modem_gap_cumulative_limit() {
        let mut b = JitterBuffer::new(12);
        gap_packet(&mut b, 1, 160); b.pop_modem_frame(160).unwrap();
        for seq in [3,5,7] {
            gap_packet(&mut b, seq, 160);
            if seq != 7 { for _ in 0..2 { assert!(b.pop_modem_frame(160).is_none()); } }
            assert_eq!(b.pop_modem_frame(160).unwrap()[0], seq as u8);
        }
        assert_eq!(b.gap_wait_total, 4);
    }
    #[test]
    fn modem_gap_respects_remainder() {
        let mut b = JitterBuffer::new(12);
        gap_packet(&mut b, 1, 320); b.pop_modem_frame(160).unwrap();
        gap_packet(&mut b, 3, 160);
        assert_eq!(b.pop_modem_frame(160).unwrap(), vec![1;160]);
        assert_eq!(b.gap_wait_total, 0);
        assert!(b.pop_modem_frame(160).is_none());
    }
    #[test]
    fn modem_gap_wraparound() {
        let mut b = JitterBuffer::new(12);
        gap_packet(&mut b, 65535, 160); b.pop_modem_frame(160).unwrap();
        gap_packet(&mut b, 1, 160); assert!(b.pop_modem_frame(160).is_none());
        gap_packet(&mut b, 0, 160); assert_eq!(b.pop_modem_frame(160).unwrap(), vec![0;160]);
        assert_eq!(b.skipped_sequences, 0);
    }
    #[test]
    fn modem_gap_reset_keeps_budget() {
        let mut b = JitterBuffer::new(12);
        gap_packet(&mut b, 1, 160); b.pop_modem_frame(160).unwrap();
        gap_packet(&mut b, 3, 160); assert!(b.pop_modem_frame(160).is_none());
        b.reset_stream(); assert_eq!(b.gap_wait_total, 1); assert_eq!(b.gap_wait, 0);
    }


    #[test]
    fn one_block_reserve_covers_a_late_tick_without_rebuffering() {
        let mut buffer = JitterBuffer::with_prefetch(12, 1);
        let packet = |seq: u16| {
            let raw = build_g711(0, seq, seq as u32 * 160, 7, false, &[seq as u8; 160]);
            RtpPacket::parse(&raw).unwrap()
        };
        buffer.push(&packet(1));
        assert!(buffer.pop_frame(160).is_none());
        buffer.push(&packet(2));
        assert_eq!(buffer.pop_frame(160).unwrap()[0], 1);
        // No packet on this tick. The reserve still delivers block 2.
        assert_eq!(buffer.pop_frame(160).unwrap()[0], 2);
        buffer.push(&packet(4));
        buffer.push(&packet(3));
        assert_eq!(buffer.pop_frame(160).unwrap()[0], 3);
        assert_eq!(buffer.pop_frame(160).unwrap()[0], 4);
        assert!(buffer.pop_frame(160).is_none());
        buffer.push(&packet(5));
        assert_eq!(buffer.pop_frame(160).unwrap()[0], 5);
    }

    #[test]
    fn g711_frames_preserve_samples_across_packet_sizes_and_wrap() {
        let mut buffer = JitterBuffer::with_prefetch(12, 2);
        let source: Vec<u8> = (0..640).map(|i| i as u8).collect();
        let mut offset = 0;
        let mut output = Vec::new();
        for (i, len) in [80, 80, 240, 240].into_iter().enumerate() {
            let raw = build_g711(8, 65534u16.wrapping_add(i as u16), offset as u32,
                7, false, &source[offset..offset+len]);
            assert!(buffer.push(&RtpPacket::parse(&raw).unwrap()));
            offset += len;
            while let Some(frame) = buffer.pop_frame(160) {
                output.extend(frame);
            }
            if offset < 480 {
                assert!(output.is_empty());
            }
        }
        assert_eq!(output, source);
        assert_eq!(buffer.queued_samples(), 0);
    }

    #[test]
    fn a_prefetch_buffer_holds_audio_back_until_it_is_deep_enough() {
        let mut buffer = JitterBuffer::with_prefetch(8, 3);
        assert_eq!(buffer.prefetch(), 3);
        for sequence in 10u16..=11 {
            let raw = build_g711(0, sequence, sequence as u32 * 160, 7, false, &[1u8; 160]);
            assert!(buffer.push(&RtpPacket::parse(&raw).unwrap()));
        }
        assert!(!buffer.ready(), "2 of 3 packets is not standing delay yet");
        assert!(buffer.pop().is_none(), "play-out must not start before the delay exists");
        let raw = build_g711(0, 12u16, 12u32 * 160, 7, false, &[2u8; 160]);
        assert!(buffer.push(&RtpPacket::parse(&raw).unwrap()));
        assert!(buffer.ready());
        let payload = buffer.pop().expect("the third packet opens play-out");
        assert_eq!(payload[0], 1, "the oldest packet plays first");
    }

    #[test]
    fn standing_delay_is_what_saves_a_late_packet() {
        // A plain buffer has already moved its cursor past a packet that shows
        // up late, so the packet is lost. With prefetch it is still ahead of
        // the cursor and gets reordered into place instead.
        let mut plain = JitterBuffer::new(8);
        let mut paced = JitterBuffer::with_prefetch(8, 4);
        for buffer in [&mut plain, &mut paced] {
            for sequence in [1u16, 2, 4, 3] {
                let raw = build_g711(0, sequence, sequence as u32 * 160, 5, false, &[sequence as u8; 160]);
                let packet = RtpPacket::parse(&raw).unwrap();
                // The plain buffer plays every packet immediately, so by the
                // time 3 arrives the cursor is at 4 and 3 is late.
                let accepted = buffer.push(&packet);
                if buffer.prefetch() == 0 {
                    let _ = buffer.pop();
                }
                assert!(accepted || buffer.prefetch() == 0, "paced buffer lost a packet");
            }
        }
        let (_, plain_late, _, _) = plain.quality();
        let (_, paced_late, _, paced_depth) = paced.quality();
        assert!(plain_late >= 1, "the unpaced buffer should have lost the late packet");
        assert_eq!(paced_late, 0, "the paced buffer must absorb it");
        assert!(paced_depth >= 3, "depth should show the standing delay, got {paced_depth}");
    }

    #[test]
    fn round_trips_a_packet() {
        let raw = build_g711(0, 42, 160, 0xdeadbeef, true, &[7u8; 160]);
        let packet = RtpPacket::parse(&raw).unwrap();
        assert_eq!(packet.payload_type, 0);
        assert_eq!(packet.sequence, 42);
        assert_eq!(packet.timestamp, 160);
        assert_eq!(packet.ssrc, 0xdeadbeef);
        assert!(packet.marker);
        assert_eq!(packet.payload.len(), 160);
        assert_eq!(packet.payload, vec![7u8; 160]);
    }

    #[test]
    fn rejects_short_and_bad_version() {
        assert_eq!(RtpPacket::parse(&[0u8; 4]), Err(RtpError::TooShort));
        let mut raw = build_g711(0, 1, 0, 1, false, &[0u8; 20]);
        raw[0] = 0x40;
        assert_eq!(RtpPacket::parse(&raw), Err(RtpError::BadVersion));
    }

    #[test]
    fn honours_csrc_count() {
        let mut raw = build_g711(0, 1, 0, 1, false, &[1u8; 20]);
        raw[0] |= 0x01; // one CSRC
        let mut with_csrc = raw[..12].to_vec();
        with_csrc.extend_from_slice(&[0u8; 4]);
        with_csrc.extend_from_slice(&raw[12..]);
        let packet = RtpPacket::parse(&with_csrc).unwrap();
        assert_eq!(packet.payload, vec![1u8; 20]);
    }

    #[test]
    fn jitter_buffer_reorders() {
        let mut buffer = JitterBuffer::new(8);
        let p1 = RtpPacket::parse(&build_g711(0, 100, 0, 5, false, &[1u8; 160])).unwrap();
        let p3 = RtpPacket::parse(&build_g711(0, 102, 320, 5, false, &[3u8; 160])).unwrap();
        let p2 = RtpPacket::parse(&build_g711(0, 101, 160, 5, false, &[2u8; 160])).unwrap();
        assert!(buffer.push(&p1));
        assert!(buffer.push(&p3));
        assert!(buffer.push(&p2));
        assert_eq!(buffer.pop().unwrap()[0], 1);
        assert_eq!(buffer.pop().unwrap()[0], 2);
        assert_eq!(buffer.pop().unwrap()[0], 3);
        assert!(buffer.pop().is_none());
    }

    #[test]
    fn jitter_buffer_drops_duplicates_and_stale() {
        let mut buffer = JitterBuffer::new(8);
        let p = RtpPacket::parse(&build_g711(0, 10, 0, 5, false, &[1u8; 160])).unwrap();
        assert!(buffer.push(&p));
        assert!(!buffer.push(&p));
        buffer.pop();
        let stale = RtpPacket::parse(&build_g711(0, 9, 0, 5, false, &[1u8; 160])).unwrap();
        assert!(!buffer.push(&stale));
    }

    #[test]
    fn jitter_buffer_isolates_streams_by_ssrc() {
        let mut buffer = JitterBuffer::new(8);
        let a = RtpPacket::parse(&build_g711(0, 1, 0, 5, false, &[1u8; 160])).unwrap();
        let b = RtpPacket::parse(&build_g711(0, 1, 0, 6, false, &[1u8; 160])).unwrap();
        assert!(buffer.push(&a));
        assert!(!buffer.push(&b));
    }
}
