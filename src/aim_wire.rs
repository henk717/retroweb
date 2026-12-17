//! Isolated OSCAR packet codecs. Work in progress; not a server or enabled in RetroWeb.
//! Format based on AOL's published OSCAR framing specification.
const HEADER: usize = 6;
const SNAC_HEADER: usize = 10;
const MAX_FLAP: usize = u16::MAX as usize;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WireError {
    #[cfg(test)]
    InvalidMarker,
    Oversized,
    Truncated,
    InvalidChannel,
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Flap {
    pub channel: u8,
    pub sequence: u16,
    pub payload: Vec<u8>,
}
impl Flap {
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        if !(1..=5).contains(&self.channel) {
            return Err(WireError::InvalidChannel);
        }
        if self.payload.len() > MAX_FLAP {
            return Err(WireError::Oversized);
        }
        let mut out = Vec::with_capacity(HEADER + self.payload.len());
        out.extend_from_slice(&[b'*', self.channel]);
        out.extend_from_slice(&self.sequence.to_be_bytes());
        out.extend_from_slice(&(self.payload.len() as u16).to_be_bytes());
        out.extend_from_slice(&self.payload);
        Ok(out)
    }
    /// Returns None for an incomplete stream; returns number of bytes consumed
    /// so that callers can retain later frames already received on the socket.
    #[cfg(test)]
    pub fn decode(input: &[u8]) -> Result<Option<(Self, usize)>, WireError> {
        if input.is_empty() {
            return Ok(None);
        }
        if input[0] != b'*' {
            return Err(WireError::InvalidMarker);
        }
        if input.len() < HEADER {
            return Ok(None);
        }
        let channel = input[1];
        if !(1..=5).contains(&channel) {
            return Err(WireError::InvalidChannel);
        }
        let len = u16::from_be_bytes([input[4], input[5]]) as usize;
        let consumed = HEADER + len;
        if input.len() < consumed {
            return Ok(None);
        }
        Ok(Some((
            Flap {
                channel,
                sequence: u16::from_be_bytes([input[2], input[3]]),
                payload: input[HEADER..consumed].to_vec(),
            },
            consumed,
        )))
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snac {
    pub family: u16,
    pub subtype: u16,
    pub flags: u16,
    pub request_id: u32,
    pub data: Vec<u8>,
}
impl Snac {
    pub fn decode(bytes: &[u8]) -> Result<Self, WireError> {
        if bytes.len() < SNAC_HEADER {
            return Err(WireError::Truncated);
        }
        Ok(Self {
            family: u16::from_be_bytes([bytes[0], bytes[1]]),
            subtype: u16::from_be_bytes([bytes[2], bytes[3]]),
            flags: u16::from_be_bytes([bytes[4], bytes[5]]),
            request_id: u32::from_be_bytes([bytes[6], bytes[7], bytes[8], bytes[9]]),
            data: bytes[10..].to_vec(),
        })
    }
    pub fn encode(&self) -> Result<Vec<u8>, WireError> {
        if self.data.len() > MAX_FLAP - SNAC_HEADER {
            return Err(WireError::Oversized);
        }
        let mut out = Vec::with_capacity(SNAC_HEADER + self.data.len());
        out.extend_from_slice(&self.family.to_be_bytes());
        out.extend_from_slice(&self.subtype.to_be_bytes());
        out.extend_from_slice(&self.flags.to_be_bytes());
        out.extend_from_slice(&self.request_id.to_be_bytes());
        out.extend_from_slice(&self.data);
        Ok(out)
    }
}
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tlv {
    pub kind: u16,
    pub value: Vec<u8>,
}
pub fn parse_tlvs(mut bytes: &[u8]) -> Result<Vec<Tlv>, WireError> {
    let mut out = Vec::new();
    while !bytes.is_empty() {
        if bytes.len() < 4 {
            return Err(WireError::Truncated);
        }
        let kind = u16::from_be_bytes([bytes[0], bytes[1]]);
        let len = u16::from_be_bytes([bytes[2], bytes[3]]) as usize;
        bytes = &bytes[4..];
        if bytes.len() < len {
            return Err(WireError::Truncated);
        }
        out.push(Tlv {
            kind,
            value: bytes[..len].to_vec(),
        });
        bytes = &bytes[len..];
    }
    Ok(out)
}
pub fn encode_tlv(item: &Tlv) -> Result<Vec<u8>, WireError> {
    if item.value.len() > MAX_FLAP {
        return Err(WireError::Oversized);
    }
    let mut out = Vec::with_capacity(4 + item.value.len());
    out.extend_from_slice(&item.kind.to_be_bytes());
    out.extend_from_slice(&(item.value.len() as u16).to_be_bytes());
    out.extend_from_slice(&item.value);
    Ok(out)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn flap_fragmentation_and_concatenation() {
        let a = Flap {
            channel: 1,
            sequence: 65535,
            payload: vec![0, 0, 0, 1],
        };
        let b = Flap {
            channel: 5,
            sequence: 0,
            payload: vec![],
        };
        let first = a.encode().unwrap();
        for i in 0..first.len() {
            assert_eq!(Flap::decode(&first[..i]), Ok(None));
        }
        let mut all = first.clone();
        all.extend(b.encode().unwrap());
        let (v, n) = Flap::decode(&all).unwrap().unwrap();
        assert_eq!(v, a);
        assert_eq!(n, first.len());
        assert_eq!(Flap::decode(&all[n..]).unwrap().unwrap().0, b);
    }
    #[test]
    fn flap_limits_and_invalid() {
        assert_eq!(Flap::decode(b"!"), Err(WireError::InvalidMarker));
        assert_eq!(
            Flap {
                channel: 0,
                sequence: 0,
                payload: vec![]
            }
            .encode(),
            Err(WireError::InvalidChannel)
        );
        assert_eq!(
            Flap {
                channel: 2,
                sequence: 0,
                payload: vec![0; 65536]
            }
            .encode(),
            Err(WireError::Oversized)
        );
        let max = Flap {
            channel: 2,
            sequence: 1,
            payload: vec![2; 65535],
        };
        assert_eq!(
            Flap::decode(&max.encode().unwrap()).unwrap().unwrap().0,
            max
        );
    }
    #[test]
    fn snac_network_order() {
        let x = Snac {
            family: 0x17,
            subtype: 6,
            flags: 0x8000,
            request_id: 0x12345678,
            data: vec![3, 4],
        };
        assert_eq!(
            &x.encode().unwrap()[..10],
            &[0, 23, 0, 6, 0x80, 0, 0x12, 0x34, 0x56, 0x78]
        );
        assert_eq!(Snac::decode(&x.encode().unwrap()).unwrap(), x);
        assert_eq!(Snac::decode(&[0; 9]), Err(WireError::Truncated));
    }
    #[test]
    fn tlvs_roundtrip_and_reject_truncation() {
        let t = Tlv {
            kind: 1,
            value: b"Alice".to_vec(),
        };
        let bytes = encode_tlv(&t).unwrap();
        assert_eq!(parse_tlvs(&bytes).unwrap(), vec![t]);
        for i in 1..bytes.len() {
            assert_eq!(parse_tlvs(&bytes[..i]), Err(WireError::Truncated));
        }
        assert_eq!(parse_tlvs(&[]).unwrap(), Vec::new());
    }
}

/// Decode the ICBM channel-one fragment list inside the message TLV. The
/// returned string can contain AIM markup: it must be converted to plain text
/// before forwarding to MSN or feeding it to a bot.
pub fn decode_message(mut bytes: &[u8]) -> Result<String, WireError> {
    let mut found = None;
    while !bytes.is_empty() {
        if bytes.len() < 4 {
            return Err(WireError::Truncated);
        }
        let (id, version) = (bytes[0], bytes[1]);
        let len = u16::from_be_bytes([bytes[2], bytes[3]]) as usize;
        bytes = &bytes[4..];
        if bytes.len() < len {
            return Err(WireError::Truncated);
        }
        let payload = &bytes[..len];
        bytes = &bytes[len..];
        if id != 1 {
            continue;
        }
        if version != 1 || payload.len() < 4 || found.is_some() {
            return Err(WireError::Truncated);
        }
        let charset = u16::from_be_bytes([payload[0], payload[1]]);
        let text = &payload[4..];
        let string = match charset {
            0 if text.is_ascii() => std::str::from_utf8(text)
                .map_err(|_| WireError::Truncated)?
                .to_owned(),
            3 => text.iter().map(|b| char::from(*b)).collect(),
            2 if text.len() % 2 == 0 => {
                let values = text
                    .chunks_exact(2)
                    .map(|c| u16::from_be_bytes([c[0], c[1]]));
                let mut out = String::new();
                for value in values {
                    if (0xD800..=0xDFFF).contains(&value) {
                        return Err(WireError::Truncated);
                    }
                    out.push(char::from_u32(value as u32).ok_or(WireError::Truncated)?)
                }
                out
            }
            _ => return Err(WireError::Truncated),
        };
        found = Some(string);
    }
    found.ok_or(WireError::Truncated)
}
/// Encode an ASCII or UCS-2 BE channel-one message, replacing code points
/// outside the BMP as specified by the classic protocol.
pub fn encode_message(text: &str) -> Result<Vec<u8>, WireError> {
    let ascii = text.is_ascii();
    let mut payload = Vec::new();
    payload.extend_from_slice(&(if ascii { 0u16 } else { 2u16 }).to_be_bytes());
    payload.extend_from_slice(&[0, 0]);
    if ascii {
        payload.extend_from_slice(text.as_bytes())
    } else {
        for c in text.chars() {
            let u = if (c as u32) > 0xffff {
                0xfffd
            } else {
                c as u16
            };
            payload.extend_from_slice(&u.to_be_bytes());
        }
    }
    if payload.len() > u16::MAX as usize {
        return Err(WireError::Oversized);
    }
    let capabilities = if ascii { &[1, 1, 2][..] } else { &[1, 6][..] };
    let mut result = vec![5, 1, 0, capabilities.len() as u8];
    result.extend_from_slice(capabilities);
    result.extend_from_slice(&[1, 1]);
    result.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    result.extend_from_slice(&payload);
    Ok(result)
}
#[cfg(test)]
mod icbm_tests {
    use super::*;
    #[test]
    fn roundtrip_ascii_and_ucs2() {
        for s in ["Hello!", "Héllö 世界", "smile 😀"] {
            let b = encode_message(s).unwrap();
            let decoded = decode_message(&b).unwrap();
            assert_eq!(decoded, s.replace('😀', "�"));
            for i in 1..b.len() {
                if i == 7 || (s.is_ascii() == false && i == 6) {
                    continue;
                }
                assert!(decode_message(&b[..i]).is_err());
            }
        }
    }
    #[test]
    fn malformed_and_encodings() {
        assert!(decode_message(&[1, 1, 0, 5, 0, 2, 0, 0, 0xff]).is_err());
        assert!(decode_message(&[1, 1, 0, 6, 0, 2, 0, 0, 0xd8, 0]).is_err());
        assert_eq!(
            decode_message(&[1, 1, 0, 5, 0, 3, 0, 0, 0xe9]).unwrap(),
            "é"
        );
        assert!(decode_message(&[1, 1, 0, 5, 0, 99, 0, 0, 0x61]).is_err());
    }
}
