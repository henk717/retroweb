//! OSCAR chat-room support for the RetroWeb AIM service.
//!
//! The classic AIM client offered a chat room where every member saw the
//! messages of the others. The wire format follows the OSCAR food-group
//! definitions published by AOL and reimplemented by Open OSCAR Server
//! v0.25.0 (MIT): the client negotiates a room cookie through the ChatNav
//! food group (`0x000d`) and then exchanges messages on the Chat food group
//! (`0x000e`).
//!
//! RetroWeb serves one connection for the whole room: the client that asked
//! for the room info joins it, and every member of that connection receives
//! the messages of the others. Rooms live in memory for the lifetime of the
//! server process.

use std::{
    collections::HashMap,
    time::{SystemTime, UNIX_EPOCH},
};

// Food groups.
pub const CHAT_NAV: u16 = 0x000d;
pub const CHAT: u16 = 0x000e;

// ChatNav subtypes.
pub const NAV_REQUEST_CHAT_RIGHTS: u16 = 0x0002;
pub const NAV_REQUEST_EXCHANGE_INFO: u16 = 0x0003;
pub const NAV_REQUEST_ROOM_INFO: u16 = 0x0004;
pub const NAV_CREATE_ROOM: u16 = 0x0008;
pub const NAV_INFO: u16 = 0x0009;

// Chat subtypes.
pub const CHAT_ROOM_INFO_UPDATE: u16 = 0x0002;
pub const CHAT_USERS_JOINED: u16 = 0x0003;
pub const CHAT_USERS_LEFT: u16 = 0x0004;
pub const CHAT_MSG_TO_HOST: u16 = 0x0005;
pub const CHAT_MSG_TO_CLIENT: u16 = 0x0006;

// Exchanges: 4 is the public exchange, 5 the private one.
pub const PUBLIC_EXCHANGE: u16 = 4;
pub const PRIVATE_EXCHANGE: u16 = 5;

// Navigation TLV tags.
pub const NAV_TLV_MAX_CONCURRENT_ROOMS: u16 = 0x0002;
pub const NAV_TLV_EXCHANGE_INFO: u16 = 0x0003;
pub const NAV_TLV_ROOM_INFO: u16 = 0x0004;

// Room TLV tags.
pub const ROOM_TLV_CLASS_PERMS: u16 = 0x0002;
pub const ROOM_TLV_MAX_CONCURRENT_ROOMS: u16 = 0x0003;
pub const ROOM_TLV_MAX_NAME_LEN: u16 = 0x0004;
pub const ROOM_TLV_FULLY_QUALIFIED_NAME: u16 = 0x006a;
pub const ROOM_TLV_CREATE_TIME: u16 = 0x00ca;
pub const ROOM_TLV_FLAGS: u16 = 0x00c9;
pub const ROOM_TLV_MAX_MSG_LEN: u16 = 0x00d1;
pub const ROOM_TLV_MAX_OCCUPANCY: u16 = 0x00d2;
pub const ROOM_TLV_ROOM_NAME: u16 = 0x00d3;
pub const ROOM_TLV_NAV_CREATE_PERMS: u16 = 0x00d5;
pub const ROOM_TLV_CHARSET1: u16 = 0x00d6;
pub const ROOM_TLV_LANG1: u16 = 0x00d7;
pub const ROOM_TLV_CHARSET2: u16 = 0x00d8;
pub const ROOM_TLV_LANG2: u16 = 0x00d9;

// Chat message TLV tags.
pub const CHAT_TLV_PUBLIC_WHISPER_FLAG: u16 = 0x0001;
pub const CHAT_TLV_WHISPER_TO_USER: u16 = 0x0002;
pub const CHAT_TLV_SENDER_INFO: u16 = 0x0003;
pub const CHAT_TLV_MESSAGE_INFO: u16 = 0x0005;
pub const CHAT_TLV_ENABLE_REFLECTION: u16 = 0x0006;

// Nested message-info TLV tags.
pub const MESSAGE_TLV_TEXT: u16 = 0x0001;
pub const MESSAGE_TLV_ENCODING: u16 = 0x0002;
pub const MESSAGE_TLV_LANG: u16 = 0x0003;

/// Rooms a single client may hold at the same time.
pub const MAX_CONCURRENT_ROOMS: u8 = 10;
/// Longest accepted room name, in bytes.
pub const MAX_ROOM_NAME_LEN: u16 = 100;
/// Longest accepted chat message, in bytes.
pub const MAX_MESSAGE_LEN: u16 = 4000;
/// Largest number of members in one room.
pub const MAX_OCCUPANCY: u16 = 100;

/// A SNAC that the chat service pushes to a connected client.
#[derive(Clone, Debug)]
pub struct ChatOut {
    pub family: u16,
    pub subtype: u16,
    pub request_id: u32,
    pub data: Vec<u8>,
}

/// One chat room and its members.
#[derive(Clone, Debug)]
pub struct Room {
    pub cookie: u64,
    pub name: String,
    pub exchange: u16,
    pub members: Vec<String>,
    pub created: u32,
}

/// In-memory room registry.
#[derive(Default)]
pub struct Rooms {
    rooms: HashMap<u64, Room>,
    next_cookie: u64,
}

impl Rooms {
    /// Create a room owned by `owner` and join it.
    pub fn create(&mut self, owner: &str, exchange: u16, name: &str) -> Room {
        self.next_cookie += 1;
        // Cookies are handed out as decimal strings on the wire and as
        // 64 bit numbers inside chat messages; keep both in sync.
        let cookie = 0x5f00_0000_0000u64 + self.next_cookie;
        let room = Room {
            cookie,
            name: name.chars().take(MAX_ROOM_NAME_LEN as usize).collect(),
            exchange,
            members: vec![owner.to_owned()],
            created: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_secs() as u32)
                .unwrap_or(0),
        };
        self.rooms.insert(cookie, room.clone());
        room
    }

    pub fn get(&self, cookie: u64) -> Option<&Room> {
        self.rooms.get(&cookie)
    }

    /// Join `member` to the room; returns the room after the change.
    pub fn join(&mut self, cookie: u64, member: &str) -> Option<Room> {
        let room = self.rooms.get_mut(&cookie)?;
        if room.members.len() >= MAX_OCCUPANCY as usize {
            return None;
        }
        if !room.members.iter().any(|m| m == member) {
            room.members.push(member.to_owned());
        }
        Some(room.clone())
    }

    /// Remove `member` from the room. Rooms that lose their last member are
    /// dropped.
    pub fn leave(&mut self, cookie: u64, member: &str) -> Option<Room> {
        let room = self.rooms.get_mut(&cookie)?;
        room.members.retain(|m| m != member);
        if room.members.is_empty() {
            self.rooms.remove(&cookie);
            None
        } else {
            Some(room.clone())
        }
    }

    /// Every room the member currently belongs to.
    pub fn rooms_of(&self, member: &str) -> Vec<u64> {
        self.rooms
            .iter()
            .filter(|(_, room)| room.members.iter().any(|m| m == member))
            .map(|(cookie, _)| *cookie)
            .collect()
    }

}

/// Encode one TLV.
pub fn tlv(kind: u16, value: &[u8]) -> Vec<u8> {
    let mut out = kind.to_be_bytes().to_vec();
    out.extend_from_slice(&(value.len() as u16).to_be_bytes());
    out.extend_from_slice(value);
    out
}

/// The bare "user information" structure used by the OSCAR user lists.
pub fn user_info(name: &str) -> Vec<u8> {
    let bytes = name.as_bytes();
    let mut out = vec![bytes.len().min(255) as u8];
    out.extend_from_slice(&bytes[..bytes.len().min(255)]);
    out.extend_from_slice(&[0, 0, 0, 1]);
    out.extend(tlv(1, &[0, 0x10]));
    out
}

/// A sequence of user information structures, as the chat food group uses.
pub fn users_body(names: &[String]) -> Vec<u8> {
    let mut out = Vec::new();
    for name in names {
        out.extend(user_info(name));
    }
    out
}

/// Capabilities of one exchange.
pub fn exchange_info_block() -> Vec<u8> {
    let mut out = Vec::new();
    out.extend(tlv(ROOM_TLV_CLASS_PERMS, &0x0010u16.to_be_bytes()));
    out.extend(tlv(ROOM_TLV_MAX_CONCURRENT_ROOMS, &[MAX_CONCURRENT_ROOMS]));
    out.extend(tlv(ROOM_TLV_MAX_NAME_LEN, &MAX_ROOM_NAME_LEN.to_be_bytes()));
    out.extend(tlv(ROOM_TLV_FLAGS, &15u16.to_be_bytes()));
    out.extend(tlv(ROOM_TLV_NAV_CREATE_PERMS, &[2]));
    out.extend(tlv(ROOM_TLV_CHARSET1, b"us-ascii"));
    out.extend(tlv(ROOM_TLV_LANG1, b"en"));
    out.extend(tlv(ROOM_TLV_CHARSET2, b"us-ascii"));
    out.extend(tlv(ROOM_TLV_LANG2, b"en"));
    out
}

/// Body of the chat room information structure.
///
/// The layout matches the `ChatRoomInfoUpdate` structure of the chat food
/// group: exchange (u16), cookie (length-prefixed string), instance number
/// (u16), detail level (u8) followed by the room TLV block. The same body is
/// used inside the navigation answer and in the `0x0e/0x02` room information
/// update that the server pushes to a client that joins a room.
pub fn room_info_body(room: &Room) -> Vec<u8> {
    let mut out = room.exchange.to_be_bytes().to_vec();
    let cookie = room.cookie.to_string();
    out.push(cookie.len() as u8);
    out.extend_from_slice(cookie.as_bytes());
    out.extend_from_slice(&1u16.to_be_bytes()); // instance number
    out.push(2); // detail level
    out.extend(tlv(ROOM_TLV_ROOM_NAME, room.name.as_bytes()));
    out.extend(tlv(ROOM_TLV_FULLY_QUALIFIED_NAME, room.name.as_bytes()));
    out.extend(tlv(ROOM_TLV_CREATE_TIME, &room.created.to_be_bytes()));
    out.extend(tlv(ROOM_TLV_FLAGS, &15u16.to_be_bytes()));
    out.extend(tlv(ROOM_TLV_MAX_MSG_LEN, &MAX_MESSAGE_LEN.to_be_bytes()));
    out.extend(tlv(ROOM_TLV_MAX_OCCUPANCY, &MAX_OCCUPANCY.to_be_bytes()));
    out
}

/// Body of the navigation answer. It carries the exchange capabilities, or
/// the room information when a room was requested.
pub fn nav_info(exchange: Option<u16>, room: Option<&Room>) -> Vec<u8> {
    let mut out = tlv(NAV_TLV_MAX_CONCURRENT_ROOMS, &[MAX_CONCURRENT_ROOMS]);
    if let Some(room) = room {
        out.extend(tlv(NAV_TLV_ROOM_INFO, &room_info_body(room)));
    } else if let Some(exchange) = exchange {
        let mut info = exchange.to_be_bytes().to_vec();
        info.extend(exchange_info_block());
        out.extend(tlv(NAV_TLV_EXCHANGE_INFO, &info));
    }
    out
}

/// A parsed chat navigation request that carries a room.
#[derive(Debug, Clone)]
pub struct RoomRequest {
    pub exchange: u16,
    pub cookie: String,
    pub tlvs: Vec<(u16, Vec<u8>)>,
}

impl RoomRequest {
    /// The room name the client asked for, if any.
    pub fn room_name(&self) -> Option<String> {
        self.tlvs
            .iter()
            .find(|(kind, _)| *kind == ROOM_TLV_ROOM_NAME)
            .and_then(|(_, value)| std::str::from_utf8(value).ok())
            .map(str::to_owned)
    }
    /// The room cookie as a number.
    pub fn cookie_number(&self) -> Option<u64> {
        self.cookie.parse::<u64>().ok()
    }
}

/// Parse the room request structures of the navigation food group.
pub fn parse_room_request(body: &[u8]) -> Option<RoomRequest> {
    if body.len() < 5 {
        return None;
    }
    let exchange = u16::from_be_bytes([body[0], body[1]]);
    let len = body[2] as usize;
    if body.len() < 3 + len + 3 {
        return None;
    }
    let cookie = String::from_utf8_lossy(&body[3..3 + len]).into_owned();
    let p = 3 + len;
    let tlvs = parse_tlv_block(&body[p + 3..]);
    Some(RoomRequest {
        exchange,
        cookie,
        tlvs,
    })
}

/// A parsed chat message that a client sent to a room.
#[derive(Debug, Clone)]
pub struct ChatMessage {
    pub cookie: u64,
    pub channel: u16,
    pub tlvs: Vec<(u16, Vec<u8>)>,
}

impl ChatMessage {
    /// The plain text of the message.
    pub fn text(&self) -> Option<String> {
        let info = self
            .tlvs
            .iter()
            .find(|(kind, _)| *kind == CHAT_TLV_MESSAGE_INFO)
            .map(|(_, value)| value)?;
        let nested = parse_tlv_block(info);
        nested
            .iter()
            .find(|(kind, _)| *kind == MESSAGE_TLV_TEXT)
            .and_then(|(_, value)| std::str::from_utf8(value).ok())
            .map(str::to_owned)
    }
    /// Set when the message is only meant for one member.
    pub fn whisper_to(&self) -> Option<String> {
        self.tlvs
            .iter()
            .find(|(kind, _)| *kind == CHAT_TLV_WHISPER_TO_USER)
            .and_then(|(_, value)| std::str::from_utf8(value).ok())
            .map(str::to_owned)
    }
    /// True when the message is public even though it names a recipient.
    pub fn is_public(&self) -> bool {
        self.tlvs
            .iter()
            .any(|(kind, _)| *kind == CHAT_TLV_PUBLIC_WHISPER_FLAG)
    }
    /// True when the client wants its own message echoed back.
    pub fn wants_reflection(&self) -> bool {
        self.tlvs
            .iter()
            .any(|(kind, _)| *kind == CHAT_TLV_ENABLE_REFLECTION)
    }
}

/// Parse the body of a chat message that a client sent to the server.
pub fn parse_chat_message(body: &[u8]) -> Option<ChatMessage> {
    if body.len() < 10 {
        return None;
    }
    let cookie = u64::from_be_bytes([
        body[0], body[1], body[2], body[3], body[4], body[5], body[6], body[7],
    ]);
    let channel = u16::from_be_bytes([body[8], body[9]]);
    Some(ChatMessage {
        cookie,
        channel,
        tlvs: parse_tlv_block(&body[10..]),
    })
}

/// Build the body of a chat message that the server sends to the members.
pub fn chat_message_body(
    cookie: u64,
    channel: u16,
    sender: &[u8],
    message_info: &[u8],
    extra: &[(u16, Vec<u8>)],
) -> Vec<u8> {
    let mut out = cookie.to_be_bytes().to_vec();
    out.extend(channel.to_be_bytes());
    out.extend(tlv(CHAT_TLV_SENDER_INFO, sender));
    out.extend(tlv(CHAT_TLV_MESSAGE_INFO, message_info));
    for (kind, value) in extra {
        out.extend(tlv(*kind, value));
    }
    out
}

/// Build the nested message-info block for a plain text message.
pub fn message_info(text: &str) -> Vec<u8> {
    let mut out = tlv(MESSAGE_TLV_TEXT, &text.as_bytes()[..text.len().min(4000)]);
    out.extend(tlv(MESSAGE_TLV_ENCODING, b"us-ascii"));
    out.extend(tlv(MESSAGE_TLV_LANG, b"en"));
    out
}

/// Parse a sequence of TLVs.
pub fn parse_tlv_block(mut data: &[u8]) -> Vec<(u16, Vec<u8>)> {
    let mut out = Vec::new();
    while data.len() >= 4 {
        let kind = u16::from_be_bytes([data[0], data[1]]);
        let len = u16::from_be_bytes([data[2], data[3]]) as usize;
        if data.len() < 4 + len {
            break;
        }
        out.push((kind, data[4..4 + len].to_vec()));
        data = &data[4 + len..];
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn room_request_roundtrip() {
        let mut body = PUBLIC_EXCHANGE.to_be_bytes().to_vec();
        let cookie = "1234567890123";
        body.push(cookie.len() as u8);
        body.extend_from_slice(cookie.as_bytes());
        body.extend(1u16.to_be_bytes());
        body.push(2);
        body.extend(tlv(ROOM_TLV_ROOM_NAME, b"Lobby"));
        let request = parse_room_request(&body).expect("room request");
        assert_eq!(request.exchange, PUBLIC_EXCHANGE);
        assert_eq!(request.cookie, cookie);
        assert_eq!(request.cookie_number(), Some(1234567890123));
        assert_eq!(request.room_name().as_deref(), Some("Lobby"));
    }

    #[test]
    fn chat_message_roundtrip() {
        let info = message_info("hello room");
        let body = chat_message_body(42, 7, &user_info("bob"), &info, &[]);
        let message = parse_chat_message(&body).expect("chat message");
        assert_eq!(message.cookie, 42);
        assert_eq!(message.channel, 7);
        assert_eq!(message.text().as_deref(), Some("hello room"));
        assert!(!message.wants_reflection());
    }

    #[test]
    fn rooms_track_members() {
        let mut rooms = Rooms::default();
        let room = rooms.create("bob", PRIVATE_EXCHANGE, "Test room");
        assert_eq!(room.members, vec!["bob".to_string()]);
        rooms.join(room.cookie, "carol");
        assert_eq!(
            rooms.get(room.cookie).map(|r| r.members.clone()),
            Some(vec!["bob".to_string(), "carol".to_string()])
        );
        assert_eq!(rooms.rooms_of("carol"), vec![room.cookie]);
        rooms.leave(room.cookie, "bob");
        rooms.leave(room.cookie, "carol");
        assert!(rooms.get(room.cookie).is_none());
        assert_eq!(rooms.rooms.len(), 0);
    }
}
