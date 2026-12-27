//! Authentic 1990s dial-up modem & ISDN bandwidth + handshake latency simulator.
//!
//! Paces outbound response chunks in realistic PPP/SLIP frame sizes (`512` bytes) so both
//! vintage browsers (Netscape Navigator, IE 3/4/5) and the Web Portal frame progressively
//! render HTML tables and GIF scanlines line-by-line at true 14.4k / 28.8k / 56k speeds.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncWrite, AsyncWriteExt};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ModemProfile {
    Unlimited,
    #[serde(rename = "isdn_128k", alias = "isdn128k")]
    Isdn128k,
    V90_56k,
    V34_33k,
    V34_28k,
    V32_14k,
    #[serde(rename = "bell_9600", alias = "bell9600")]
    Bell9600,
}

impl Default for ModemProfile {
    fn default() -> Self {
        Self::Unlimited
    }
}

impl ModemProfile {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Unlimited => "Unlimited (LAN / T3)",
            Self::Isdn128k => "ISDN Dual-B (128 kbps)",
            Self::V90_56k => "56k V.90 Modem (~48 kbps eff.)",
            Self::V34_33k => "33.6k V.34+ Modem",
            Self::V34_28k => "28.8k V.34 Modem",
            Self::V32_14k => "14.4k V.32bis Modem",
            Self::Bell9600 => "9600 Baud V.32",
        }
    }

    pub fn from_str_loose(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "unlimited" | "lan" | "t3" | "off" => Some(Self::Unlimited),
            "isdn_128k" | "isdn" | "128k" => Some(Self::Isdn128k),
            "v90_56k" | "56k" => Some(Self::V90_56k),
            "v34_33k" | "33.6k" | "33k" => Some(Self::V34_33k),
            "v34_28k" | "28.8k" | "28k" => Some(Self::V34_28k),
            "v32_14k" | "14.4k" | "14k" => Some(Self::V32_14k),
            "bell_9600" | "9600" | "9.6k" => Some(Self::Bell9600),
            _ => None,
        }
    }

    /// Effective payload bytes/sec after PPP/HDLC framing overhead.
    pub fn bytes_per_sec(&self) -> Option<usize> {
        match self {
            Self::Unlimited => None,
            Self::Isdn128k => Some(16_000),
            Self::V90_56k => Some(5_800),
            Self::V34_33k => Some(4_100),
            Self::V34_28k => Some(3_500),
            Self::V32_14k => Some(1_750),
            Self::Bell9600 => Some(1_150),
        }
    }

    /// A per-response approximation only. True per-packet network delay and
    /// queueing are modeled by the PPP link, not by an HTTP proxy.
    pub fn handshake_latency_ms(&self) -> u64 {
        crate::modem_link::LinkProfile::for_modem(*self).map(|p|u64::from(p.one_way_ms)*2).unwrap_or(0)
    }
    fn response_delay_ms(&self) -> u64 {
        let Some(p)=crate::modem_link::LinkProfile::for_modem(*self) else {return 0;};
        use std::sync::atomic::{AtomicU64,Ordering};
        static COUNTER:AtomicU64=AtomicU64::new(1);
        let nanos=std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d|d.as_nanos() as u64).unwrap_or(0);
        let mut x=nanos ^ COUNTER.fetch_add(0x9e37_79b9_7f4a_7c15,Ordering::Relaxed);
        x^=x>>30;x=x.wrapping_mul(0xbf58_476d_1ce4_e5b9);x^=x>>27;x=x.wrapping_mul(0x94d0_49bb_1331_11eb);x^=x>>31;
        let jitter=u64::from(p.jitter_ms)*2;
        let delta=if jitter==0 {0} else {(x%(jitter*2+1)) as i64-jitter as i64};
        let retry=if p.retry_per_10000>0 && (x>>24)%10000<u64::from(p.retry_per_10000) {u64::from(p.retry_ms)} else {0};
        ((self.handshake_latency_ms() as i64+delta).max(0) as u64)+retry
    }

}

/// Write an HTTP body with optional realistic dial-up modem pacing.
#[cfg(test)]
pub async fn write_body_throttled<W: AsyncWrite + Unpin>(
    writer: &mut W,
    body: &[u8],
    profile: ModemProfile,
) -> std::io::Result<()> {
    write_body_throttled_part(writer, body, profile, true).await
}

#[cfg(test)]
pub async fn write_body_throttled_part<W: AsyncWrite + Unpin>(
    writer: &mut W, body: &[u8], profile: ModemProfile, initial: bool,
) -> std::io::Result<()> {
    write_body_throttled_shared(writer, body, profile, initial, None).await
}

/// Portal-only shared modem line; hold the FIFO lock for one frame, not a whole resource.
pub async fn write_body_throttled_shared<W: AsyncWrite + Unpin>(
    writer: &mut W, body: &[u8], profile: ModemProfile, initial: bool,
    line: Option<&tokio::sync::Mutex<()>>,
) -> std::io::Result<()> {
    let Some(bps) = profile.bytes_per_sec() else {
        writer.write_all(body).await?;
        writer.flush().await?;
        return Ok(());
    };

    let latency = if initial {profile.response_delay_ms()} else {0};
    if latency > 0 {
        tokio::time::sleep(Duration::from_millis(latency)).await;
    }

    const PPP_MTU_FRAME: usize = 512;
    for chunk in body.chunks(PPP_MTU_FRAME) {
        let _slot = match line { Some(line) => Some(line.lock().await), None => None };
        let start = tokio::time::Instant::now();
        writer.write_all(chunk).await?;
        writer.flush().await?;
        let target_micros = ((chunk.len() as u128) * 1_000_000) / (bps as u128);
        let target_dur = Duration::from_micros(target_micros as u64);
        let elapsed = start.elapsed();
        if target_dur > elapsed {
            tokio::time::sleep(target_dur - elapsed).await;
        }
    }
    Ok(())
}

/// Shared by the concurrent HTTP connections belonging to one portal browser.
pub fn portal_line(key: String) -> std::sync::Arc<tokio::sync::Mutex<()>> {
    use std::sync::{Arc, Mutex, OnceLock, Weak};
    use std::collections::HashMap;
    type Line = tokio::sync::Mutex<()>;
    static LINES: OnceLock<Mutex<HashMap<String, Weak<Line>>>> = OnceLock::new();
    let mut lines = LINES.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner());
    lines.retain(|_, line| line.strong_count() > 0);
    if let Some(line) = lines.get(&key).and_then(Weak::upgrade) { return line; }
    let line = Arc::new(Line::new(()));
    lines.insert(key, Arc::downgrade(&line));
    line
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_modem_profile_parsing() {
        assert_eq!(
            ModemProfile::from_str_loose("56k"),
            Some(ModemProfile::V90_56k)
        );
        assert_eq!(
            ModemProfile::from_str_loose("28.8k"),
            Some(ModemProfile::V34_28k)
        );
        assert_eq!(
            ModemProfile::from_str_loose("unlimited"),
            Some(ModemProfile::Unlimited)
        );
    }

    #[tokio::test]
    async fn portal_requests_share_one_modem_line() {
        let line = portal_line("browser-a".to_string());
        assert!(std::sync::Arc::ptr_eq(&line, &portal_line("browser-a".to_string())));
        assert!(!std::sync::Arc::ptr_eq(&line, &portal_line("browser-b".to_string())));
        let mut a = Vec::new();
        let mut b = Vec::new();
        let bytes = [42; 1024];
        let start = tokio::time::Instant::now();
        let (one, two) = tokio::join!(
            write_body_throttled_shared(&mut a, &bytes, ModemProfile::Bell9600, false, Some(&line)),
            write_body_throttled_shared(&mut b, &bytes, ModemProfile::Bell9600, false, Some(&line)),
        );
        one.unwrap(); two.unwrap();
        assert_eq!(a, bytes); assert_eq!(b, bytes);
        assert!(start.elapsed() >= Duration::from_millis(1700), "parallel resources exceeded shared line rate");
    }

    #[tokio::test]
    async fn test_write_body_unlimited() {
        let mut out = Vec::new();
        write_body_throttled(&mut out, b"Hello 1996!", ModemProfile::Unlimited)
            .await
            .unwrap();
        assert_eq!(out, b"Hello 1996!");
    }
}
