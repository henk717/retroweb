//! Xfire protocol framing and attribute codecs.
//!
//! Little endian throughout. Attribute values use the type identifiers defined
//! by the Xfire client protocol (see docs/XFireProtocol.md in the PFire
//! project, MIT). Like OSCAR, the format is unencrypted and unauthenticated
//! at the transport layer.
//!
//! A few attribute names are written as a single raw byte instead of the
//! usual u8 length prefix plus UTF-8 name. Which messages use which form is
//! fixed by the client; see `raw_name_kinds`.

pub const ATTR_STRING: u8 = 0x01;
pub const ATTR_INT: u8 = 0x02;
pub const ATTR_SID: u8 = 0x03;
pub const ATTR_LIST: u8 = 0x04;
pub const ATTR_STRING_MAP: u8 = 0x05;
pub const ATTR_DID: u8 = 0x06;
pub const ATTR_INT8: u8 = 0x08;
pub const ATTR_INT8_MAP: u8 = 0x09;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WireError {
    Oversized,
    Truncated,
    Invalid,
}

type Result<T> = std::result::Result<T, WireError>;

#[derive(Debug, Clone, PartialEq)]
pub enum AttrValue {
    Str(String),
    Int(i32),
    Byte(u8),
    Sid([u8; 16]),
    Did([u8; 21]),
    ListInt(Vec<i32>),
    ListStr(Vec<String>),
    ListSid(Vec<[u8; 16]>),
    ListListInt(Vec<Vec<i32>>),
    /// List of 21-byte chat-room identifiers (attribute type 0x06 items).
    ListDid(Vec<[u8; 21]>),
    StringMap(Vec<(String, AttrValue)>),
    IntMap(Vec<(i32, AttrValue)>),
}
impl AttrValue {
    fn type_id(&self) -> u8 {
        match self {
            AttrValue::Str(_) => ATTR_STRING,
            AttrValue::Int(_) => ATTR_INT,
            AttrValue::Byte(_) => ATTR_INT8,
            AttrValue::Sid(_) => ATTR_SID,
            AttrValue::Did(_) => ATTR_DID,
            AttrValue::ListInt(_) | AttrValue::ListStr(_) | AttrValue::ListSid(_) | AttrValue::ListListInt(_) | AttrValue::ListDid(_) => ATTR_LIST,
            AttrValue::StringMap(_) => ATTR_STRING_MAP,
            AttrValue::IntMap(_) => ATTR_INT8_MAP,
        }
    }
    pub fn as_str(&self) -> Option<&str> {
        match self {
            AttrValue::Str(s) => Some(s),
            _ => None,
        }
    }
    pub fn as_int(&self) -> Option<i32> {
        match self {
            AttrValue::Int(v) => Some(*v),
            AttrValue::Byte(v) => Some(*v as i32),
            _ => None,
        }
    }
    /// Look up a child of an integer-keyed attribute map (type 0x09).
    pub fn int_map_get(&self, key: i32) -> Option<&AttrValue> {
        match self {
            AttrValue::IntMap(entries) => entries.iter().find(|(k, _)| *k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    pub fn int_map_int(&self, key: i32) -> Option<i32> {
        self.int_map_get(key).and_then(AttrValue::as_int)
    }
    pub fn int_map_str(&self, key: i32) -> Option<&str> {
        self.int_map_get(key).and_then(AttrValue::as_str)
    }
    pub fn int_map_byte(&self, key: i32) -> Option<u8> {
        match self.int_map_get(key) {
            Some(AttrValue::Byte(v)) => Some(*v),
            Some(AttrValue::Int(v)) => u8::try_from(*v).ok(),
            _ => None,
        }
    }
    /// Room identifiers carried by an integer-keyed map entry. The client
    /// sends a single identifier for most commands but a list when it asks
    /// for several rooms at once.
    pub fn int_map_dids(&self, key: i32) -> Vec<[u8; 21]> {
        match self.int_map_get(key) {
            Some(AttrValue::Did(did)) => vec![*did],
            Some(AttrValue::ListDid(dids)) => dids.clone(),
            _ => Vec::new(),
        }
    }
    /// User ids carried by an integer-keyed map entry. The client sends a
    /// list when it invites several people and a single id when it kicks or
    /// re-permissions one member.
    pub fn int_map_userids(&self, key: i32) -> Vec<i32> {
        match self.int_map_get(key) {
            Some(AttrValue::ListInt(items)) => items.clone(),
            Some(AttrValue::Int(value)) => vec![*value],
            _ => Vec::new(),
        }
    }
    pub fn string_map_get(&self, key: &str) -> Option<&AttrValue> {
        match self {
            AttrValue::StringMap(entries) => entries.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }
    pub fn string_map_int(&self, key: &str) -> Option<i32> {
        self.string_map_get(key).and_then(AttrValue::as_int)
    }
    pub fn string_map_str(&self, key: &str) -> Option<&str> {
        self.string_map_get(key).and_then(AttrValue::as_str)
    }
    pub fn string_map_byte(&self, key: &str) -> Option<u8> {
        match self.string_map_get(key) {
            Some(AttrValue::Byte(v)) => Some(*v),
            Some(AttrValue::Int(v)) => u8::try_from(*v).ok(),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct XAttr {
    /// Raw attribute name bytes as they appear on the wire (without the
    /// length prefix for textual names).
    pub name: Vec<u8>,
    /// True when the name is a single raw byte (no length prefix).
    pub raw_name: bool,
    pub value: AttrValue,
}
impl XAttr {
    pub fn text(name: &str, value: AttrValue) -> Self {
        Self {
            name: name.as_bytes().to_vec(),
            raw_name: false,
            value,
        }
    }
    pub fn raw(name: u8, value: AttrValue) -> Self {
        Self {
            name: vec![name],
            raw_name: true,
            value,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct XMessage {
    pub kind: u16,
    pub attrs: Vec<XAttr>,
}
impl XMessage {
    pub fn new(kind: u16) -> Self {
        Self {
            kind,
            attrs: Vec::new(),
        }
    }
    pub fn attr(mut self, attr: XAttr) -> Self {
        self.attrs.push(attr);
        self
    }
    pub fn attr_value<'a>(&'a self, text_name: &str) -> Option<&'a AttrValue> {
        self.attrs
            .iter()
            .find(|a| !a.raw_name && a.name.as_slice() == text_name.as_bytes())
            .map(|a| &a.value)
    }
    pub fn attr_raw<'a>(&'a self, raw_name: u8) -> Option<&'a AttrValue> {
        self.attrs
            .iter()
            .find(|a| a.raw_name && a.name == [raw_name])
            .map(|a| &a.value)
    }
    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut body = Vec::with_capacity(3 + self.attrs.len() * 16);
        body.extend_from_slice(&self.kind.to_le_bytes());
        body.push(u8::try_from(self.attrs.len()).map_err(|_| WireError::Oversized)?);
        for attr in &self.attrs {
            encode_attr(&mut body, attr)?;
        }
        let size = u16::try_from(body.len() + 2).map_err(|_| WireError::Oversized)?;
        let mut out = Vec::with_capacity(size as usize);
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&body);
        Ok(out)
    }
    /// Decode one complete message frame from the start of `input`.
    /// Returns the message and the number of bytes consumed.
    /// Returns Ok(None) if more bytes are needed.
    pub fn decode(input: &[u8]) -> Result<Option<(Self, usize)>> {
        if input.len() < 2 {
            return Ok(None);
        }
        let size = u16::from_le_bytes([input[0], input[1]]) as usize;
        if size < 3 {
            return Err(WireError::Invalid);
        }
        if input.len() < size {
            return Ok(None);
        }
        let frame = &input[..size];
        let kind = u16::from_le_bytes([frame[2], frame[3]]);
        let count = frame[4] as usize;
        let mut attrs = Vec::with_capacity(count);
        let mut rest = &frame[5..];
        for _ in 0..count {
            let (attr, used) = decode_attr(rest, raw_name_kinds(kind))?;
            attrs.push(attr);
            rest = &rest[used..];
        }
        Ok(Some((Self { kind, attrs }, size)))
    }
}

/// Client-originated messages whose attribute names are written as a single
/// raw byte without a length prefix. Matches the client's own behaviour;
/// every other message uses the u8-length-prefixed form.
///
/// The room notifications (kinds 350 and up) are server-originated and are
/// listed as well: they use the same single-byte form, and knowing that
/// lets the same codec round-trip a room exchange in both directions.
fn raw_name_kinds(kind: u16) -> bool {
    matches!(kind, 22 | 26 | 27 | 28 | 32) || (350..=390).contains(&kind)
}

fn encode_attr(body: &mut Vec<u8>, attr: &XAttr) -> Result<()> {
    if !attr.raw_name {
        let n = u8::try_from(attr.name.len()).map_err(|_| WireError::Oversized)?;
        body.push(n);
    }
    body.extend_from_slice(&attr.name);
    body.push(attr.value.type_id());
    encode_value(body, &attr.value)
}

fn encode_value(out: &mut Vec<u8>, value: &AttrValue) -> Result<()> {
    match value {
        AttrValue::Str(s) => {
            let bytes = s.as_bytes();
            out.extend_from_slice(&(bytes.len() as u16).to_le_bytes());
            out.extend_from_slice(bytes);
        }
        AttrValue::Int(v) => out.extend_from_slice(&v.to_le_bytes()),
        AttrValue::Byte(v) => out.push(*v),
        AttrValue::Sid(v) => out.extend_from_slice(v),
        AttrValue::Did(v) => out.extend_from_slice(v),
        AttrValue::ListInt(items) => {
            out.push(ATTR_INT);
            out.extend_from_slice(&(items.len() as u16).to_le_bytes());
            for item in items {
                out.extend_from_slice(&item.to_le_bytes());
            }
        }
        AttrValue::ListStr(items) => {
            out.push(ATTR_STRING);
            out.extend_from_slice(&(items.len() as u16).to_le_bytes());
            for item in items {
                encode_value(out, &AttrValue::Str(item.clone()))?;
            }
        }
        AttrValue::ListSid(items) => {
            out.push(ATTR_SID);
            out.extend_from_slice(&(items.len() as u16).to_le_bytes());
            for item in items {
                out.extend_from_slice(item);
            }
        }
        AttrValue::ListListInt(items) => {
            out.push(ATTR_LIST);
            out.extend_from_slice(&(items.len() as u16).to_le_bytes());
            for item in items {
                encode_value(out, &AttrValue::ListInt(item.clone()))?;
            }
        }
        AttrValue::ListDid(items) => {
            out.push(ATTR_DID);
            out.extend_from_slice(&(items.len() as u16).to_le_bytes());
            for item in items {
                out.extend_from_slice(item);
            }
        }
        AttrValue::StringMap(entries) => {
            out.push(u8::try_from(entries.len()).map_err(|_| WireError::Oversized)?);
            for (key, value) in entries {
                let bytes = key.as_bytes();
                out.push(u8::try_from(bytes.len()).map_err(|_| WireError::Oversized)?);
                out.extend_from_slice(bytes);
                out.push(value.type_id());
                encode_value(out, value)?;
            }
        }
        AttrValue::IntMap(entries) => {
            out.push(u8::try_from(entries.len()).map_err(|_| WireError::Oversized)?);
            for (key, value) in entries {
                out.push(u8::try_from(*key).map_err(|_| WireError::Oversized)?);
                out.push(value.type_id());
                encode_value(out, value)?;
            }
        }
    }
    Ok(())
}

fn decode_attr(input: &[u8], raw_name: bool) -> Result<(XAttr, usize)> {
    let (name, next) = read_name(input, raw_name)?;
    let mut rest = &input[next..];
    if rest.is_empty() {
        return Err(WireError::Truncated);
    }
    let type_id = rest[0];
    rest = &rest[1..];
    let (value, used) = decode_value(rest, type_id)?;
    Ok((XAttr { name, raw_name, value }, next + 1 + used))
}

fn read_name(input: &[u8], raw_name: bool) -> Result<(Vec<u8>, usize)> {
    if raw_name {
        if input.is_empty() {
            return Err(WireError::Truncated);
        }
        return Ok((input[..1].to_vec(), 1));
    }
    if input.is_empty() {
        return Err(WireError::Truncated);
    }
    let n = input[0] as usize;
    if input.len() < 1 + n {
        return Err(WireError::Truncated);
    }
    Ok((input[1..1 + n].to_vec(), 1 + n))
}

fn decode_value(input: &[u8], type_id: u8) -> Result<(AttrValue, usize)> {
    match type_id {
        ATTR_STRING => {
            if input.len() < 2 {
                return Err(WireError::Truncated);
            }
            let n = u16::from_le_bytes([input[0], input[1]]) as usize;
            if input.len() < 2 + n {
                return Err(WireError::Truncated);
            }
            // Compatibility shim, not a validating parser: a 2006 Windows
            // client can emit legacy code page bytes in chat text. Decode
            // lossily rather than drop the frame (and the session).
            let s = String::from_utf8_lossy(&input[2..2 + n]).into_owned();
            Ok((AttrValue::Str(s), 2 + n))
        }
        ATTR_INT => {
            if input.len() < 4 {
                return Err(WireError::Truncated);
            }
            Ok((
                AttrValue::Int(i32::from_le_bytes([input[0], input[1], input[2], input[3]])),
                4,
            ))
        }
        ATTR_SID => {
            if input.len() < 16 {
                return Err(WireError::Truncated);
            }
            let mut sid = [0; 16];
            sid.copy_from_slice(&input[..16]);
            Ok((AttrValue::Sid(sid), 16))
        }
        ATTR_DID => {
            if input.len() < 21 {
                return Err(WireError::Truncated);
            }
            let mut did = [0; 21];
            did.copy_from_slice(&input[..21]);
            Ok((AttrValue::Did(did), 21))
        }
        ATTR_INT8 => {
            if input.is_empty() {
                return Err(WireError::Truncated);
            }
            Ok((AttrValue::Byte(input[0]), 1))
        }
        ATTR_LIST => {
            if input.is_empty() {
                return Err(WireError::Truncated);
            }
            let item_type = input[0];
            if input.len() < 3 {
                return Err(WireError::Truncated);
            }
            let count = u16::from_le_bytes([input[1], input[2]]) as usize;
            let mut used = 3;
            match item_type {
                ATTR_INT => {
                    need(input, used, count * 4)?;
                    let mut items = Vec::with_capacity(count);
                    for _ in 0..count {
                        items.push(i32::from_le_bytes([
                            input[used],
                            input[used + 1],
                            input[used + 2],
                            input[used + 3],
                        ]));
                        used += 4;
                    }
                    Ok((AttrValue::ListInt(items), used))
                }
                ATTR_STRING => {
                    let mut items = Vec::with_capacity(count);
                    for _ in 0..count {
                        let (value, consumed) = decode_value(&input[used..], ATTR_STRING)?;
                        match value {
                            AttrValue::Str(s) => items.push(s),
                            _ => return Err(WireError::Invalid),
                        }
                        used += consumed;
                    }
                    Ok((AttrValue::ListStr(items), used))
                }
                ATTR_SID => {
                    need(input, used, count * 16)?;
                    let mut items = Vec::with_capacity(count);
                    for _ in 0..count {
                        let mut sid = [0; 16];
                        sid.copy_from_slice(&input[used..used + 16]);
                        used += 16;
                        items.push(sid);
                    }
                    Ok((AttrValue::ListSid(items), used))
                }
                ATTR_LIST => {
                    let mut items = Vec::with_capacity(count);
                    for _ in 0..count {
                        let (value, consumed) = decode_value(&input[used..], ATTR_LIST)?;
                        match value {
                            AttrValue::ListInt(inner) => items.push(inner),
                            _ => return Err(WireError::Invalid),
                        }
                        used += consumed;
                    }
                    Ok((AttrValue::ListListInt(items), used))
                }
                ATTR_DID => {
                    need(input, used, count * 21)?;
                    let mut items = Vec::with_capacity(count);
                    for _ in 0..count {
                        let mut did = [0; 21];
                        did.copy_from_slice(&input[used..used + 21]);
                        used += 21;
                        items.push(did);
                    }
                    Ok((AttrValue::ListDid(items), used))
                }
                _ => Err(WireError::Invalid),
            }
        }
        ATTR_STRING_MAP => {
            if input.is_empty() {
                return Err(WireError::Truncated);
            }
            let count = input[0] as usize;
            let mut used = 1;
            let mut entries = Vec::with_capacity(count);
            for _ in 0..count {
                // Quirk: string-keyed maps use a u8 length prefix for the key.
                if input.len() < used + 1 {
                    return Err(WireError::Truncated);
                }
                let n = input[used] as usize;
                used += 1;
                need(input, used, n)?;
                let key = String::from_utf8_lossy(&input[used..used + n]).into_owned();
                used += n;
                if input.len() < used + 1 {
                    return Err(WireError::Truncated);
                }
                let type_id = input[used];
                used += 1;
                let (value, consumed) = decode_value(&input[used..], type_id)?;
                used += consumed;
                entries.push((key, value));
            }
            Ok((AttrValue::StringMap(entries), used))
        }
        ATTR_INT8_MAP => {
            if input.is_empty() {
                return Err(WireError::Truncated);
            }
            let count = input[0] as usize;
            let mut used = 1;
            let mut entries = Vec::with_capacity(count);
            for _ in 0..count {
                if input.len() < used + 1 {
                    return Err(WireError::Truncated);
                }
                let key = input[used] as i32;
                used += 1;
                if input.len() < used + 1 {
                    return Err(WireError::Truncated);
                }
                let type_id = input[used];
                used += 1;
                let (value, consumed) = decode_value(&input[used..], type_id)?;
                used += consumed;
                entries.push((key, value));
            }
            Ok((AttrValue::IntMap(entries), used))
        }
        _ => Err(WireError::Invalid),
    }
}

fn need(input: &[u8], used: usize, amount: usize) -> Result<()> {
    if input.len() < used + amount {
        return Err(WireError::Truncated);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sid(byte: u8) -> [u8; 16] {
        [byte; 16]
    }

    #[test]
    fn documented_version_example_decodes() {
        // From the XFire protocol specification (Iain McGinniss): a simple
        // client version message 12 00 03 00 01 ...
        let raw = [
            0x12, 0x00, 0x03, 0x00, 0x01, 0x07, b'v', b'e', b'r', b's', b'i', b'o', b'n', 0x02,
            0x43, 0x00, 0x00, 0x00,
        ];
        let (msg, used) = XMessage::decode(&raw).unwrap().unwrap();
        assert_eq!(used, raw.len());
        assert_eq!(msg.kind, 3);
        assert_eq!(msg.attr_value("version"), Some(&AttrValue::Int(0x43)));
    }

    #[test]
    fn session_assign_byte_layout() {
        // 132 is server-originated; assert the exact bytes the client expects.
        let msg = XMessage::new(132)
            .attr(XAttr::text(
                "sid",
                AttrValue::ListSid(vec![sid(1)]),
            ))
            .attr(XAttr::text("userid", AttrValue::ListInt(vec![7])))
            .attr(XAttr::raw(0x0b, AttrValue::Byte(0)));
        let bytes = msg.encode().unwrap();
        // size(2) + kind(2) + count(1) + attrs
        let body = &bytes[2..];
        assert_eq!(&body[..3], &[132, 0, 3]);
        // textual attr "sid": 03 73 69 64 04 03 00 01 <16 bytes>
        assert_eq!(&body[3..8], &[3, b's', b'i', b'd', 4]);
        assert_eq!(&body[8..11], &[ATTR_SID, 1, 0]);
        // sid attr spans body[3..27]: 1 + 3 name bytes + 1 type byte + 19 value bytes
        let tail = &body[27..];
        // textual attr "userid"
        assert_eq!(&tail[..9], &[6, b'u', b's', b'e', b'r', b'i', b'd', 4, ATTR_INT]);
        // raw 0x0b attr: name byte only, type 0x08, value 0
        let end = &tail[9 + 2 + 4..];
        assert_eq!(end, &[0x0b, ATTR_INT8, 0]);
    }

    #[test]
    fn raw_named_group_messages_layout() {
        // Groups message: raw 0x19/0x1a names, no length prefix.
        let msg = XMessage::new(151)
            .attr(XAttr::raw(0x19, AttrValue::ListInt(vec![1, 2])))
            .attr(XAttr::raw(0x1a, AttrValue::ListStr(vec!["Buddies".into(), "Games".into()])));
        let bytes = msg.encode().unwrap();
        let body = &bytes[2..];
        assert_eq!(&body[..3], &[151, 0, 2]);
        assert_eq!(body[3], 0x19);
        assert_eq!(body[4], ATTR_LIST);
        assert_eq!(&body[5..8], &[ATTR_INT, 2, 0]);
        assert_eq!(body[16], 0x1a);
    }

    #[test]
    fn status_change_raw_2e_name() {
        let msg = XMessage::new(32).attr(XAttr::raw(0x2e, AttrValue::Str("away".into())));
        let bytes = msg.encode().unwrap();
        let (decoded, _) = XMessage::decode(&bytes).unwrap().unwrap();
        assert_eq!(decoded.attr_raw(0x2e), Some(&AttrValue::Str("away".into())));
    }

    #[test]
    fn chat_peermsg_string_map_roundtrip() {
        let msg = XMessage::new(133).attr(XAttr::text(
            "peermsg",
            AttrValue::StringMap(vec![
                ("msgtype".into(), AttrValue::Byte(0)),
                ("imindex".into(), AttrValue::Int(12)),
                ("im".into(), AttrValue::Str("hello 世界".into())),
            ]),
        ));
        let bytes = msg.encode().unwrap();
        let (decoded, _) = XMessage::decode(&bytes).unwrap().unwrap();
        let map = decoded.attr_value("peermsg").unwrap();
        assert_eq!(map.string_map_byte("msgtype"), Some(0));
        assert_eq!(map.string_map_int("imindex"), Some(12));
        assert_eq!(map.string_map_str("im"), Some("hello 世界"));
    }

    #[test]
    fn client_preferences_layout() {
        // 141 is server-originated; assert the exact bytes the client expects.
        let msg = XMessage::new(141).attr(XAttr::raw(
            0x4c,
            AttrValue::IntMap(vec![(6, AttrValue::Str("1".into())), (7, AttrValue::Str("0".into()))]),
        ));
        let bytes = msg.encode().unwrap();
        let body = &bytes[2..];
        assert_eq!(&body[..3], &[141, 0, 1]);
        assert_eq!(&body[3..5], &[0x4c, ATTR_INT8_MAP]);
        assert_eq!(body[5], 2); // two entries
        // Int8 key, ATTR_STRING type, u16-LE string length, bytes
        assert_eq!(&body[6..10], &[6, ATTR_STRING, 1, 0]);
        assert_eq!(body[10], b'1');
        assert_eq!(&body[11..15], &[7, ATTR_STRING, 1, 0]);
        assert_eq!(body[15], b'0');
    }

    #[test]
    fn truncated_and_oversized_rejected() {
        let msg = XMessage::new(133).attr(XAttr::text("sid", AttrValue::Sid(sid(9))));
        let bytes = msg.encode().unwrap();
        for i in 0..bytes.len() {
            assert!(XMessage::decode(&bytes[..i]).map(|v| v.is_none()).unwrap_or(false) || XMessage::decode(&bytes[..i]).is_err());
        }
        let mut huge = vec![0u8; 2];
        huge[0] = 0xff;
        huge[1] = 0xff;
        assert!(XMessage::decode(&huge).unwrap().is_none());
    }

    #[test]
    fn oversized_message_refused() {
        let big = "x".repeat(70_000);
        let msg = XMessage::new(2).attr(XAttr::text("im", AttrValue::Str(big)));
        assert_eq!(msg.encode(), Err(WireError::Oversized));
    }

    #[test]
    fn attr_count_and_lists_checked() {
        // int list claims 3 items but only carries 1
        let raw = [
            0x0b, 0x00, 0x83, 0x00, 0x01, 0x07, b'u', b's', b'e', b'r', b'i', b'd', 0x04, 0x02,
            0x03, 0x00, 0x01, 0x00, 0x00, 0x00,
        ];
        assert!(XMessage::decode(&raw).is_err());
    }
}
