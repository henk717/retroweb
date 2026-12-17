//! Persistent Xfire chat rooms.
//!
//! Xfire group chat is not a fan-out of transient addressed messages. It is
//! a server-side *room* with its own identity (a 21-byte DID), its own
//! server-managed membership list and its own message routing. Clients
//! drive it with wire kind **25 (0x19)**: a frame with two named
//! attributes, `climsg` (the command code) and `msg` (an integer-keyed
//! attribute map holding the command's arguments).
//!
//! The layout was confirmed against two independent third-party clients
//! that talk to the real Xfire service:
//!
//! * `gfire` — libpurple plugin, https://github.com/gfireproject/gfire
//!   (`src/gf_chat_proto.c`, `src/gf_network.c`)
//! * `BlackFire` — Objective-C client, https://github.com/jabwd/BlackFire
//!   (`BlackFire/XFPacket.m`, `BlackFire/XFConnection.m`)
//!
//! Both agree command-for-command and byte-for-byte. See
//! `docs/XFIRE-ROOMS.md` for the full table.
//!
//! Rooms live on disk (`xfire-rooms.json` in the data directory) so a room
//! survives a restart the way the real service's rooms do.
use crate::xfire_wire::{AttrValue, XAttr, XMessage};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

/// Wire kind used for every client-originated room command.
pub(crate) const ROOM_REQUEST_KIND: u16 = 25;

/// Client command codes carried in the `climsg` attribute.
pub(crate) const CMD_CREATE_JOIN: i32 = 0x4CF4;
pub(crate) const CMD_LEAVE: i32 = 0x4CF5;
pub(crate) const CMD_SEND: i32 = 0x4CF6;
pub(crate) const CMD_TOPIC: i32 = 0x4CF8;
pub(crate) const CMD_MEMBER_PERMISSION: i32 = 0x4CF9;
pub(crate) const CMD_ROOM_INFO: i32 = 0x4CFA;
pub(crate) const CMD_KICK: i32 = 0x4CFB;
pub(crate) const CMD_INVITE: i32 = 0x4CFC;
pub(crate) const CMD_SAVE: i32 = 0x4CFD;
pub(crate) const CMD_REJECT: i32 = 0x4CFF;
pub(crate) const CMD_DEFAULT_PERMISSION: i32 = 0x4D08;
pub(crate) const CMD_MOTD: i32 = 0x4D0C;
pub(crate) const CMD_PASSWORD: i32 = 0x4D15;
pub(crate) const CMD_ACCESS: i32 = 0x4D16;
pub(crate) const CMD_SILENCED: i32 = 0x4D17;
pub(crate) const CMD_SHOW_JOIN_LEAVE: i32 = 0x4D18;

/// Attribute ids used inside the `msg` map (one byte each).
pub(crate) const A_USERID: i32 = 0x01;
pub(crate) const A_USERNAME: i32 = 0x02;
pub(crate) const A_DID: i32 = 0x04;
pub(crate) const A_ROOM_NAME: i32 = 0x05;
pub(crate) const A_REQUEST_INDEX: i32 = 0x0B;
pub(crate) const A_RESULT: i32 = 0x0C;
pub(crate) const A_NICK: i32 = 0x0D;
/// The permission the account itself holds in a room (join info, join
/// notification).
pub(crate) const A_PERMISSION: i32 = 0x12;
/// The permission a member holds, in the packets that change it.
pub(crate) const A_MEMBER_PERMISSION: i32 = 0x13;
pub(crate) const A_PERMISSION_LIST: i32 = 0x18;
pub(crate) const A_MESSAGE: i32 = 0x2E;
pub(crate) const A_SAVE: i32 = 0x2A;
pub(crate) const A_SILENCED: i32 = 0x16;
pub(crate) const A_ACCESS: i32 = 0x17;
pub(crate) const A_SHOW_JOIN_LEAVE: i32 = 0x1B;
pub(crate) const A_TIMESTAMP: i32 = 0x14;
pub(crate) const A_DEFAULT_PERMISSION: i32 = 0x49;
pub(crate) const A_MOTD: i32 = 0x4D;
pub(crate) const A_VOICE: i32 = 0x4E;
pub(crate) const A_PASSWORD: i32 = 0x5F;
pub(crate) const A_MEMBER_IDS: i32 = 0x33;
pub(crate) const A_MEMBER_PERMISSIONS: i32 = 0x44;
pub(crate) const A_MEMBER_NAMES: i32 = 0x42;
pub(crate) const A_MEMBER_NICKS: i32 = 0x43;
pub(crate) const A_ROOM_TYPE: i32 = 0xAA;
pub(crate) const A_NEW_ROOM: i32 = 0xA5;
pub(crate) const A_SECURE: i32 = 0xA6;
pub(crate) const A_AUTO_NAME: i32 = 0xA7;

/// Server notification kinds.
pub(crate) const K_TOPIC: u16 = 350;
pub(crate) const K_JOIN_INFO: u16 = 351;
pub(crate) const K_USER_JOINED: u16 = 353;
pub(crate) const K_USER_LEFT: u16 = 354;
pub(crate) const K_ROOM_MESSAGE: u16 = 355;
pub(crate) const K_INVITATION: u16 = 356;
pub(crate) const K_MEMBER_PERMISSION: u16 = 357;
pub(crate) const K_MEMBER_KICKED: u16 = 359;
pub(crate) const K_PERSISTENT_INFOS: u16 = 358;
pub(crate) const K_ROOM_INFO: u16 = 368;
pub(crate) const K_DEFAULT_PERMISSION: u16 = 370;
pub(crate) const K_MOTD: u16 = 374;
pub(crate) const K_PASSWORD: u16 = 385;
pub(crate) const K_ACCESS: u16 = 386;
pub(crate) const K_SILENCED: u16 = 388;
pub(crate) const K_SHOW_JOIN_LEAVE: u16 = 389;

/// Result codes carried in the join-info notification.
pub(crate) const RESULT_SUCCESS: i32 = 0;
pub(crate) const RESULT_PASSWORD_REQUIRED: i32 = 4;
pub(crate) const RESULT_WRONG_PASSWORD: i32 = 5;
pub(crate) const RESULT_FAILED: i32 = 1;

/// Room visibility (`0x17`).
pub(crate) const ACCESS_PUBLIC: i32 = 1;
pub(crate) const PERM_NORMAL: i32 = 2;
pub(crate) const PERM_MODERATOR: i32 = 4;
pub(crate) const PERM_ADMIN: i32 = 5;

/// The room identifier: 21 bytes, carried as attribute type 0x06.
pub(crate) type RoomId = [u8; 21];

const ROOMS_CAP: usize = 256;
const MEMBERS_CAP: usize = 64;
const NAME_CAP: usize = 64;
const MOTD_CAP: usize = 255;
const MESSAGE_CAP: usize = 1400;

pub(crate) fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub(crate) fn hex_id(did: &RoomId) -> String {
    did.iter().map(|b| format!("{b:02x}")).collect()
}

pub(crate) fn parse_id(text: &str) -> Option<RoomId> {
    if text.len() != 42 {
        return None;
    }
    let mut did = [0u8; 21];
    for (i, slot) in did.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&text[i * 2..i * 2 + 2], 16).ok()?;
    }
    Some(did)
}

/// True when the client sent the "create a room" placeholder identifier.
pub(crate) fn is_zero_id(did: &RoomId) -> bool {
    did.iter().all(|b| *b == 0)
}

/// A member of a room, as the client sees it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct RoomMember {
    pub userid: i32,
    pub name: String,
    pub nick: String,
    pub permission: i32,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct Room {
    /// Hex encoded 21-byte room identifier.
    pub did: String,
    pub name: String,
    pub motd: String,
    pub owner: i32,
    pub members: Vec<RoomMember>,
    pub default_permission: i32,
    pub access: i32,
    pub silenced: bool,
    pub show_join_leave: bool,
    /// Salted hash of the room password; empty when the room is open.
    pub password_hash: String,
    pub created: u64,
}

impl Room {
    pub(crate) fn id(&self) -> Option<RoomId> {
        parse_id(&self.did)
    }
    pub(crate) fn member(&self, userid: i32) -> Option<&RoomMember> {
        self.members.iter().find(|m| m.userid == userid)
    }
    pub(crate) fn is_member(&self, userid: i32) -> bool {
        self.member(userid).is_some()
    }
    pub(crate) fn has_password(&self) -> bool {
        !self.password_hash.is_empty()
    }
    pub(crate) fn check_password(&self, password: &str) -> bool {
        if !self.has_password() {
            return true;
        }
        let (salt, expected) = self
            .password_hash
            .split_once('$')
            .unwrap_or((self.password_hash.as_str(), ""));
        let mut hasher = Sha256::new();
        hasher.update(salt.as_bytes());
        hasher.update(password.as_bytes());
        let digest = hasher.finalize();
        expected.eq_ignore_ascii_case(&hex::encode(digest))
    }
    pub(crate) fn set_password(&mut self, password: &str) {
        if password.is_empty() {
            self.password_hash.clear();
            return;
        }
        let salt = hex::encode(Sha256::digest(format!("xfire-room-salt:{}", self.did).as_bytes()));
        let mut hasher = Sha256::new();
        hasher.update(salt.as_bytes());
        hasher.update(password.as_bytes());
        let digest = hasher.finalize();
        self.password_hash = format!("{salt}${}", hex::encode(digest));
    }
    /// Highest privilege the given member holds in this room.
    pub(crate) fn permission_of(&self, userid: i32) -> i32 {
        self.member(userid).map(|m| m.permission).unwrap_or(0)
    }
}

#[derive(Serialize, Deserialize, Default)]
struct Rooms {
    version: u8,
    entries: BTreeMap<String, Room>,
    /// The rooms an account saved, as hex identifiers, in the order it
    /// saved them.
    #[serde(default)]
    saved: BTreeMap<String, Vec<String>>,
}

/// Persistent room storage.
pub(crate) struct RoomStore {
    data: PathBuf,
    rooms: Rooms,
}

impl RoomStore {
    pub(crate) fn open(data_dir: &Path) -> Result<Self> {
        let data = data_dir.to_path_buf();
        let mut rooms: Rooms = match std::fs::read(data.join("xfire-rooms.json")) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .context("invalid Xfire room file; refusing to replace it")?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Rooms {
                version: 1,
                entries: BTreeMap::new(),
                saved: BTreeMap::new(),
            },
            Err(e) => return Err(e.into()),
        };
        if rooms.version != 1 {
            anyhow::bail!("unsupported Xfire room file version")
        }
        // Drop anything that cannot be represented: a malformed room would
        // otherwise make every later lookup fail.
        rooms.entries.retain(|key, room| {
            room.did == *key && parse_id(key).is_some() && !room.members.is_empty()
        });
        Ok(Self { data, rooms })
    }

    fn persist(&self) -> Result<()> {
        let path = self.data.join("xfire-rooms.json");
        let json = serde_json::to_vec_pretty(&self.rooms)?;
        use std::io::Write;
        let tmp = path.with_extension("json.tmp");
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut f = options.open(&tmp)?;
        let result = (|| -> Result<()> {
            f.write_all(&json)?;
            f.sync_all()?;
            drop(f);
            std::fs::rename(&tmp, &path)?;
            Ok(())
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(tmp);
        }
        result
    }

    pub(crate) fn get(&self, did: &RoomId) -> Option<&Room> {
        self.rooms.entries.get(&hex_id(did))
    }
    pub(crate) fn get_mut(&mut self, did: &RoomId) -> Option<&mut Room> {
        self.rooms.entries.get_mut(&hex_id(did))
    }
#[cfg(test)]
    pub(crate) fn exists(&self, did: &RoomId) -> bool {
        self.rooms.entries.contains_key(&hex_id(did))
    }
#[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.rooms.entries.len()
    }
#[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.rooms.entries.is_empty()
    }
    /// Insert a room, refusing to overwrite an existing one.
    pub(crate) fn insert(&mut self, room: Room) -> Result<()> {
        if self.rooms.entries.len() >= ROOMS_CAP && !self.rooms.entries.contains_key(&room.did) {
            anyhow::bail!("too many chat rooms")
        }
        self.rooms.entries.insert(room.did.clone(), room);
        self.persist()
    }
    pub(crate) fn remove(&mut self, did: &RoomId) -> Result<()> {
        self.rooms.entries.remove(&hex_id(did));
        self.persist()
    }
    pub(crate) fn save(&self) -> Result<()> {
        self.persist()
    }
    /// The first room that both users are a member of.
    pub(crate) fn shared_room(&self, a: i32, b: i32) -> Option<&Room> {
        self.rooms
            .entries
            .values()
            .find(|room| room.is_member(a) && room.is_member(b))
    }
    /// The rooms an account saved, in the order it saved them.
    pub(crate) fn saved_rooms(&self, userid: i32) -> Vec<&Room> {
        let Some(ids) = self.rooms.saved.get(&userid.to_string()) else {
            return Vec::new();
        };
        ids.iter()
            .filter_map(|hex| {
                let room = self.rooms.entries.get(hex)?;
                room.is_member(userid).then_some(room)
            })
            .collect()
    }
    /// Remember a room for an account, or forget it when `save` is false.
    pub(crate) fn set_saved(&mut self, userid: i32, did: &RoomId, save: bool) -> Result<()> {
        let key = userid.to_string();
        let ids = self.rooms.saved.entry(key).or_default();
        let hex = hex_id(did);
        if save {
            if !ids.iter().any(|id| id == &hex) {
                ids.push(hex);
            }
        } else {
            ids.retain(|id| id != &hex);
        }
        self.persist()
    }
    #[cfg(test)]
    /// Drop rooms whose last member left; a room with nobody in it is gone.
    pub(crate) fn prune_empty(&mut self) -> Result<()> {
        let before = self.rooms.entries.len();
        self.rooms.entries.retain(|_, room| !room.members.is_empty());
        if self.rooms.entries.len() != before {
            // A saved list that points at a room that is gone would keep
            // the room alive on the next login.
            let entries = &self.rooms.entries;
            for ids in self.rooms.saved.values_mut() {
                ids.retain(|hex| entries.contains_key(hex));
            }
            self.persist()?;
        }
        Ok(())
    }
}

/// The parsed contents of one kind-25 room request.
#[derive(Debug, Default)]
pub(crate) struct RoomRequest {
    pub command: i32,
    /// The room the command applies to. A request may name more than one
    /// room; this is the first one.
    pub did: Option<RoomId>,
    /// Every room the command names.
    pub dids: Vec<RoomId>,
    pub request_index: i32,
    /// The room's numeric type, kept from the directory entry.
    /// Nothing routes on it yet; the parse test asserts it survived.
    #[cfg_attr(not(test), allow(dead_code))]
    pub room_type: i32,
    pub name: Option<String>,
    pub password: Option<String>,
    pub auto_name: bool,
    pub message: Option<String>,
    pub userids: Vec<i32>,
    pub permission: Option<i32>,
    pub access: Option<i32>,
    pub silenced: Option<bool>,
    pub show_join_leave: Option<bool>,
    pub save: Option<bool>,
}

/// Parse a kind-25 frame. Returns `None` when the frame is not a usable
/// room request (missing command code or malformed map).
pub(crate) fn parse_request(message: &XMessage) -> Option<RoomRequest> {
    if message.kind != ROOM_REQUEST_KIND {
        return None;
    }
    let command = message.attr_value("climsg").and_then(AttrValue::as_int)?;
    let map = message.attr_value("msg")?;
    let mut req = RoomRequest {
        command,
        request_index: map.int_map_int(A_REQUEST_INDEX).unwrap_or(0),
        room_type: map.int_map_int(A_ROOM_TYPE).unwrap_or(1),
        ..RoomRequest::default()
    };
    req.dids = map.int_map_dids(A_DID);
    req.did = req.dids.first().copied();
    req.name = map.int_map_str(A_ROOM_NAME).map(str::to_owned);
    req.password = map.int_map_str(A_PASSWORD).map(str::to_owned);
    req.auto_name = map.int_map_byte(A_AUTO_NAME).unwrap_or(0) != 0;
    req.message = map.int_map_str(A_MESSAGE).map(str::to_owned);
    req.userids = map.int_map_userids(A_PERMISSION_LIST);
    // The client sends the new permission in 0x13.
    req.permission = map.int_map_int(A_MEMBER_PERMISSION);
    req.access = map.int_map_int(A_ACCESS);
    req.silenced = map.int_map_byte(A_SILENCED).map(|v| v != 0);
    req.show_join_leave = map.int_map_byte(A_SHOW_JOIN_LEAVE).map(|v| v != 0);
    req.save = map.int_map_byte(A_SAVE).map(|v| v != 0);
    Some(req)
}

// --- server -> client notifications -------------------------------------
//
// Every room notification uses single-byte attribute names.

fn raw(kind: u16) -> XMessage {
    XMessage::new(kind)
}

/// Kind 351: join information. This is the answer to a create/join request
/// and carries the room identifier the client must use from then on.
pub(crate) fn join_info(
    did: &RoomId,
    request_index: i32,
    result: i32,
    my_permission: i32,
    room: Option<&Room>,
) -> XMessage {
    // The client reads the attributes strictly in this order and stops at
    // the first one that is missing, so every attribute has to be written
    // exactly once and in this order.
    let (access, name, motd, secure, silenced, show_join_leave, new_room) = match room {
        Some(room) => (
            room.access,
            room.name.clone(),
            room.motd.clone(),
            room.has_password(),
            room.silenced,
            room.show_join_leave,
            room.members.len() <= 1,
        ),
        None => (
            ACCESS_PUBLIC,
            String::new(),
            String::new(),
            false,
            false,
            false,
            false,
        ),
    };
    raw(K_JOIN_INFO)
        .attr(XAttr::raw(A_DID as u8, AttrValue::Did(*did)))
        .attr(XAttr::raw(A_REQUEST_INDEX as u8, AttrValue::Int(request_index)))
        .attr(XAttr::raw(A_RESULT as u8, AttrValue::Int(result)))
        .attr(XAttr::raw(A_PERMISSION as u8, AttrValue::Int(my_permission)))
        .attr(XAttr::raw(A_ACCESS as u8, AttrValue::Int(access)))
        .attr(XAttr::raw(A_ROOM_TYPE as u8, AttrValue::Int(1)))
        .attr(XAttr::raw(A_ROOM_NAME as u8, AttrValue::Str(name)))
        .attr(XAttr::raw(A_MOTD as u8, AttrValue::Str(motd)))
        .attr(XAttr::raw(A_NEW_ROOM as u8, AttrValue::Byte(u8::from(new_room))))
        .attr(XAttr::raw(A_SECURE as u8, AttrValue::Byte(u8::from(secure))))
        .attr(XAttr::raw(A_SILENCED as u8, AttrValue::Byte(u8::from(silenced))))
        .attr(XAttr::raw(A_SHOW_JOIN_LEAVE as u8, AttrValue::Byte(u8::from(show_join_leave))))
}

/// Kind 350: the room topic changed.
pub(crate) fn topic_changed(did: &RoomId, topic: &str) -> XMessage {
    raw(K_TOPIC)
        .attr(XAttr::raw(A_DID as u8, AttrValue::Did(*did)))
        .attr(XAttr::raw(A_ROOM_NAME as u8, AttrValue::Str(topic.to_owned())))
}

/// Kind 353: a member joined.
pub(crate) fn user_joined(did: &RoomId, member: &RoomMember) -> XMessage {
    raw(K_USER_JOINED)
        .attr(XAttr::raw(A_DID as u8, AttrValue::Did(*did)))
        .attr(XAttr::raw(A_USERID as u8, AttrValue::Int(member.userid)))
        .attr(XAttr::raw(A_USERNAME as u8, AttrValue::Str(member.name.clone())))
        .attr(XAttr::raw(A_NICK as u8, AttrValue::Str(member.nick.clone())))
        .attr(XAttr::raw(A_PERMISSION as u8, AttrValue::Int(member.permission)))
}

/// Kind 354: a member left.
pub(crate) fn user_left(did: &RoomId, userid: i32) -> XMessage {
    raw(K_USER_LEFT)
        .attr(XAttr::raw(A_DID as u8, AttrValue::Did(*did)))
        .attr(XAttr::raw(A_USERID as u8, AttrValue::Int(userid)))
}

/// Kind 355: a room message.
pub(crate) fn room_message(did: &RoomId, userid: i32, text: &str) -> XMessage {
    raw(K_ROOM_MESSAGE)
        .attr(XAttr::raw(A_DID as u8, AttrValue::Did(*did)))
        .attr(XAttr::raw(A_USERID as u8, AttrValue::Int(userid)))
        .attr(XAttr::raw(A_MESSAGE as u8, AttrValue::Str(text.to_owned())))
}

/// Kind 356: an invitation to a room.
pub(crate) fn invitation(did: &RoomId, room_name: &str, inviter: &RoomMember) -> XMessage {
    raw(K_INVITATION)
        .attr(XAttr::raw(A_DID as u8, AttrValue::Did(*did)))
        .attr(XAttr::raw(A_ROOM_TYPE as u8, AttrValue::Int(1)))
        .attr(XAttr::raw(A_USERID as u8, AttrValue::Int(inviter.userid)))
        .attr(XAttr::raw(A_USERNAME as u8, AttrValue::Str(inviter.name.clone())))
        .attr(XAttr::raw(A_NICK as u8, AttrValue::Str(inviter.nick.clone())))
        .attr(XAttr::raw(A_ROOM_NAME as u8, AttrValue::Str(room_name.to_owned())))
}

/// Kind 357: a member's permission changed.
pub(crate) fn member_permission(did: &RoomId, userid: i32, permission: i32) -> XMessage {
    raw(K_MEMBER_PERMISSION)
        .attr(XAttr::raw(A_DID as u8, AttrValue::Did(*did)))
        .attr(XAttr::raw(A_PERMISSION_LIST as u8, AttrValue::Int(userid)))
        .attr(XAttr::raw(A_MEMBER_PERMISSION as u8, AttrValue::Int(permission)))
}

/// Kind 359: a member was kicked.
pub(crate) fn member_kicked(did: &RoomId, userid: i32) -> XMessage {
    raw(K_MEMBER_KICKED)
        .attr(XAttr::raw(A_DID as u8, AttrValue::Did(*did)))
        .attr(XAttr::raw(A_PERMISSION_LIST as u8, AttrValue::Int(userid)))
}

/// Kind 368: room information and the member list.
pub(crate) fn room_info(room: &Room, did: &RoomId) -> XMessage {
    raw(K_ROOM_INFO)
        .attr(XAttr::raw(A_DID as u8, AttrValue::Did(*did)))
        .attr(XAttr::raw(A_ROOM_NAME as u8, AttrValue::Str(room.name.clone())))
        .attr(XAttr::raw(A_MOTD as u8, AttrValue::Str(room.motd.clone())))
        .attr(XAttr::raw(A_VOICE as u8, AttrValue::Int(0)))
        .attr(XAttr::raw(A_DEFAULT_PERMISSION as u8, AttrValue::Int(room.default_permission)))
        .attr(XAttr::raw(A_TIMESTAMP as u8, AttrValue::Int(room.created as i32)))
        .attr(XAttr::raw(A_ACCESS as u8, AttrValue::Int(room.access)))
        .attr(XAttr::raw(A_MEMBER_IDS as u8, AttrValue::ListInt(room.members.iter().map(|m| m.userid).collect())))
        .attr(XAttr::raw(A_MEMBER_PERMISSIONS as u8, AttrValue::ListInt(room.members.iter().map(|m| m.permission).collect())))
        .attr(XAttr::raw(A_MEMBER_NAMES as u8, AttrValue::ListStr(room.members.iter().map(|m| m.name.clone()).collect())))
        .attr(XAttr::raw(A_MEMBER_NICKS as u8, AttrValue::ListStr(room.members.iter().map(|m| m.nick.clone()).collect())))
}

/// Kind 358: the summary of the rooms the client asked about. The client
/// reads three parallel lists: the room identifiers, the room types and
/// the room names.
pub(crate) fn persistent_infos(rooms: &[&Room]) -> XMessage {
    raw(K_PERSISTENT_INFOS)
        .attr(XAttr::raw(A_DID as u8, AttrValue::ListDid(
            rooms
                .iter()
                .filter_map(|room| parse_id(&room.did))
                .collect(),
        )))
        .attr(XAttr::raw(
            A_ROOM_TYPE as u8,
            AttrValue::ListInt(rooms.iter().map(|_| 1).collect()),
        ))
        .attr(XAttr::raw(
            A_ROOM_NAME as u8,
            AttrValue::ListStr(rooms.iter().map(|room| room.name.clone()).collect()),
        ))
}

/// Kind 370: the room's default permission changed.
pub(crate) fn default_permission(did: &RoomId, permission: i32) -> XMessage {
    raw(K_DEFAULT_PERMISSION)
        .attr(XAttr::raw(A_DID as u8, AttrValue::Did(*did)))
        .attr(XAttr::raw(A_MEMBER_PERMISSION as u8, AttrValue::Int(permission)))
}

/// Kind 374: the message of the day changed.
pub(crate) fn motd(did: &RoomId, text: &str) -> XMessage {
    raw(K_MOTD)
        .attr(XAttr::raw(A_DID as u8, AttrValue::Did(*did)))
        .attr(XAttr::raw(A_MESSAGE as u8, AttrValue::Str(text.to_owned())))
}

/// Kind 385: the room's password protection changed. The client reads
/// `0x5F` as a boolean here, not as the password text.
pub(crate) fn password_changed(did: &RoomId, secure: bool) -> XMessage {
    raw(K_PASSWORD)
        .attr(XAttr::raw(A_DID as u8, AttrValue::Did(*did)))
        .attr(XAttr::raw(A_PASSWORD as u8, AttrValue::Byte(u8::from(secure))))
}

/// Kind 386: the room's visibility changed.
pub(crate) fn access_changed(did: &RoomId, access: i32) -> XMessage {
    raw(K_ACCESS)
        .attr(XAttr::raw(A_DID as u8, AttrValue::Did(*did)))
        .attr(XAttr::raw(A_ACCESS as u8, AttrValue::Int(access)))
}

/// Kind 388: the room was silenced or un-silenced.
pub(crate) fn silenced_changed(did: &RoomId, silenced: bool) -> XMessage {
    raw(K_SILENCED)
        .attr(XAttr::raw(A_DID as u8, AttrValue::Did(*did)))
        .attr(XAttr::raw(A_USERID as u8, AttrValue::Int(0)))
        .attr(XAttr::raw(A_SILENCED as u8, AttrValue::Byte(u8::from(silenced))))
}

/// Kind 389: join and leave notices were switched on or off.
pub(crate) fn show_join_leave_changed(did: &RoomId, show: bool) -> XMessage {
    raw(K_SHOW_JOIN_LEAVE)
        .attr(XAttr::raw(A_DID as u8, AttrValue::Did(*did)))
        .attr(XAttr::raw(A_SHOW_JOIN_LEAVE as u8, AttrValue::Byte(u8::from(show))))
}

/// Truncate a room name to what the client accepts.
pub(crate) fn clamp_name(name: &str) -> String {
    name.chars().take(NAME_CAP).collect()
}
pub(crate) fn clamp_motd(text: &str) -> String {
    text.chars().take(MOTD_CAP).collect()
}
pub(crate) fn clamp_message(text: &str) -> String {
    text.chars().take(MESSAGE_CAP).collect()
}
pub(crate) const MEMBERS_MAX: usize = MEMBERS_CAP;

#[cfg(test)]
mod tests {
    use super::*;

    fn did(byte: u8) -> RoomId {
        [byte; 21]
    }

    /// The raw (single byte) attributes of a notification, keyed by their
    /// attribute id.
    fn raw_attributes(message: &XMessage) -> std::collections::HashMap<i32, AttrValue> {
        let mut out = std::collections::HashMap::new();
        for attr in &message.attrs {
            if attr.raw_name && attr.name.len() == 1 {
                out.insert(attr.name[0] as i32, attr.value.clone());
            }
        }
        out
    }

    #[test]
    fn room_request_parses_like_the_real_client() {
        // Layout produced by BlackFire's createNewChatRoom: two named
        // attributes, `climsg` and `msg`, the latter an integer-keyed map.
        let msg = XMessage::new(ROOM_REQUEST_KIND)
            .attr(XAttr::text("climsg", AttrValue::Int(CMD_CREATE_JOIN)))
            .attr(XAttr::text(
                "msg",
                AttrValue::IntMap(vec![
                    (A_DID, AttrValue::Did(did(0))),
                    (A_REQUEST_INDEX, AttrValue::Int(1)),
                    (A_ROOM_TYPE, AttrValue::Int(1)),
                    (A_ROOM_NAME, AttrValue::Str("Lounge".into())),
                    (A_PASSWORD, AttrValue::Str(String::new())),
                    (A_AUTO_NAME, AttrValue::Byte(0)),
                ]),
            ));
        let bytes = msg.encode().unwrap();
        let (decoded, _) = XMessage::decode(&bytes).unwrap().unwrap();
        let req = parse_request(&decoded).expect("room request parses");
        assert_eq!(req.command, CMD_CREATE_JOIN);
        assert_eq!(req.did, Some(did(0)));
        assert_eq!(req.request_index, 1);
        assert_eq!(req.room_type, 1);
        assert_eq!(req.name.as_deref(), Some("Lounge"));
        assert!(req.password.as_deref() == Some(""));
        assert!(!req.auto_name);
    }

    #[test]
    fn room_request_parses_invite_and_message_commands() {
        let invite = XMessage::new(ROOM_REQUEST_KIND)
            .attr(XAttr::text("climsg", AttrValue::Int(CMD_INVITE)))
            .attr(XAttr::text(
                "msg",
                AttrValue::IntMap(vec![
                    (A_DID, AttrValue::Did(did(7))),
                    (A_PERMISSION_LIST, AttrValue::ListInt(vec![11, 12])),
                ]),
            ));
        let (decoded, _) = XMessage::decode(&invite.encode().unwrap()).unwrap().unwrap();
        let req = parse_request(&decoded).unwrap();
        assert_eq!(req.command, CMD_INVITE);
        assert_eq!(req.did, Some(did(7)));
        assert_eq!(req.userids, vec![11, 12]);

        let send = XMessage::new(ROOM_REQUEST_KIND)
            .attr(XAttr::text("climsg", AttrValue::Int(CMD_SEND)))
            .attr(XAttr::text(
                "msg",
                AttrValue::IntMap(vec![
                    (A_DID, AttrValue::Did(did(7))),
                    (A_MESSAGE, AttrValue::Str("hello".into())),
                ]),
            ));
        let (decoded, _) = XMessage::decode(&send.encode().unwrap()).unwrap().unwrap();
        let req = parse_request(&decoded).unwrap();
        assert_eq!(req.command, CMD_SEND);
        assert_eq!(req.message.as_deref(), Some("hello"));
    }

    #[test]
    fn notifications_use_single_byte_attribute_names() {
        let msg = room_message(&did(3), 42, "hi there");
        let bytes = msg.encode().unwrap();
        let body = &bytes[2..];
        assert_eq!(&body[..3], &[(K_ROOM_MESSAGE & 0xff) as u8, (K_ROOM_MESSAGE >> 8) as u8, 3]);
        // raw name byte 0x04, type 0x06, then 21 bytes of identifier
        assert_eq!(body[3], 0x04);
        assert_eq!(body[4], 0x06);
        assert_eq!(&body[5..26], &[3u8; 21]);
        // raw name byte 0x01, type 0x02, int32 user id
        assert_eq!(body[26], 0x01);
        assert_eq!(body[27], 0x02);
        assert_eq!(i32::from_le_bytes([body[28], body[29], body[30], body[31]]), 42);
        // raw name byte 0x2e, type 0x01, u16 length, text
        assert_eq!(body[32], 0x2e);
        assert_eq!(body[33], 0x01);
        assert_eq!(u16::from_le_bytes([body[34], body[35]]), 8);
        assert_eq!(&body[36..44], b"hi there");
    }

    #[test]
    fn join_info_carries_the_server_assigned_identifier() {
        let id = did(9);
        let msg = join_info(&id, 1, RESULT_SUCCESS, PERM_ADMIN, None);
        let bytes = msg.encode().unwrap();
        let (decoded, _) = XMessage::decode(&bytes).unwrap().unwrap();
        assert_eq!(decoded.kind, K_JOIN_INFO);
        assert_eq!(decoded.attr_raw(0x04), Some(&AttrValue::Did(id)));
        assert_eq!(decoded.attr_raw(0x0c), Some(&AttrValue::Int(RESULT_SUCCESS)));
        assert_eq!(decoded.attr_raw(0x12), Some(&AttrValue::Int(PERM_ADMIN)));
    }

    #[test]
    fn room_info_lists_members_in_order() {
        let room = Room {
            did: hex_id(&did(5)),
            name: "Lounge".into(),
            motd: "welcome".into(),
            owner: 1,
            members: vec![
                RoomMember { userid: 1, name: "alice".into(), nick: "al".into(), permission: PERM_ADMIN },
                RoomMember { userid: 2, name: "bob".into(), nick: "bo".into(), permission: PERM_NORMAL },
            ],
            default_permission: PERM_NORMAL,
            access: ACCESS_PUBLIC,
            silenced: false,
            show_join_leave: true,
            password_hash: String::new(),
            created: 7,
        };
        let msg = room_info(&room, &did(5));
        let bytes = msg.encode().unwrap();
        let (decoded, _) = XMessage::decode(&bytes).unwrap().unwrap();
        assert_eq!(decoded.kind, K_ROOM_INFO);
        assert_eq!(decoded.attr_raw(0x33), Some(&AttrValue::ListInt(vec![1, 2])));
        assert_eq!(decoded.attr_raw(0x44), Some(&AttrValue::ListInt(vec![PERM_ADMIN, PERM_NORMAL])));
        assert_eq!(
            decoded.attr_raw(0x42),
            Some(&AttrValue::ListStr(vec!["alice".into(), "bob".into()]))
        );
        assert_eq!(
            decoded.attr_raw(0x43),
            Some(&AttrValue::ListStr(vec!["al".into(), "bo".into()]))
        );
    }

    #[test]
    fn passwords_are_hashed_and_verified() {
        let mut room = Room {
            did: hex_id(&did(1)),
            name: "x".into(),
            motd: String::new(),
            owner: 1,
            members: Vec::new(),
            default_permission: PERM_NORMAL,
            access: ACCESS_PUBLIC,
            silenced: false,
            show_join_leave: false,
            password_hash: String::new(),
            created: 0,
        };
        assert!(room.check_password("anything"));
        room.set_password("secret");
        assert!(room.has_password());
        assert!(!room.password_hash.contains("secret"));
        assert!(room.check_password("secret"));
        assert!(!room.check_password("wrong"));
        room.set_password("");
        assert!(!room.has_password());
    }

    #[test]
    fn room_store_persists_across_reopen() {
        let dir = std::env::temp_dir().join(format!(
            "retroweb-rooms-{}-{}",
            std::process::id(),
            now_unix()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let mut store = RoomStore::open(&dir).unwrap();
        assert!(store.is_empty());
        let room = Room {
            did: hex_id(&did(4)),
            name: "Persisted".into(),
            motd: String::new(),
            owner: 1,
            members: vec![RoomMember {
                userid: 1,
                name: "alice".into(),
                nick: "alice".into(),
                permission: PERM_ADMIN,
            }],
            default_permission: PERM_NORMAL,
            access: ACCESS_PUBLIC,
            silenced: false,
            show_join_leave: false,
            password_hash: String::new(),
            created: 1,
        };
        store.insert(room).unwrap();
        drop(store);
        let store = RoomStore::open(&dir).unwrap();
        assert_eq!(store.len(), 1);
        assert!(store.exists(&did(4)));
        assert_eq!(store.get(&did(4)).unwrap().name, "Persisted");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    fn sample_room(name: &str, owner: i32) -> Room {
        Room {
            did: hex_id(&did(4)),
            name: name.into(),
            motd: String::new(),
            owner,
            members: vec![RoomMember {
                userid: owner,
                name: "alice".into(),
                nick: "alice".into(),
                permission: PERM_ADMIN,
            }],
            default_permission: PERM_NORMAL,
            access: ACCESS_PUBLIC,
            silenced: false,
            show_join_leave: false,
            password_hash: String::new(),
            created: 1,
        }
    }

    #[test]
    fn saved_rooms_are_kept_per_account_and_survive_a_reopen() {
        let dir = std::env::temp_dir().join(format!(
            "retroweb-saved-rooms-{}-{}",
            std::process::id(),
            now_unix()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let mut store = RoomStore::open(&dir).unwrap();
        store.insert(sample_room("Kept", 1)).unwrap();
        assert!(store.saved_rooms(1).is_empty());
        store.set_saved(1, &did(4), true).unwrap();
        assert_eq!(store.saved_rooms(1).len(), 1);
        // Another account does not see it.
        assert!(store.saved_rooms(2).is_empty());
        // Saving it twice does not list it twice.
        store.set_saved(1, &did(4), true).unwrap();
        assert_eq!(store.saved_rooms(1).len(), 1);
        drop(store);
        let store = RoomStore::open(&dir).unwrap();
        assert_eq!(store.saved_rooms(1).len(), 1);
        assert_eq!(store.saved_rooms(1)[0].name, "Kept");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_saved_room_can_be_dropped_again() {
        let dir = std::env::temp_dir().join(format!(
            "retroweb-unsaved-rooms-{}-{}",
            std::process::id(),
            now_unix()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let mut store = RoomStore::open(&dir).unwrap();
        store.insert(sample_room("Dropped", 1)).unwrap();
        store.set_saved(1, &did(4), true).unwrap();
        assert_eq!(store.saved_rooms(1).len(), 1);
        store.set_saved(1, &did(4), false).unwrap();
        assert!(store.saved_rooms(1).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_saved_room_that_is_gone_is_not_saved_again() {
        // A room whose last member left is dropped. The saved list must
        // not keep pointing at it, or the room would come back on the
        // next sign-in.
        let dir = std::env::temp_dir().join(format!(
            "retroweb-pruned-rooms-{}-{}",
            std::process::id(),
            now_unix()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let mut store = RoomStore::open(&dir).unwrap();
        let mut room = sample_room("Empty", 1);
        room.members.clear();
        store.insert(room).unwrap();
        store.set_saved(1, &did(4), true).unwrap();
        assert_eq!(store.rooms.saved.get("1").map(|ids| ids.len()), Some(1));
        store.prune_empty().unwrap();
        assert!(store.rooms.saved.get("1").unwrap().is_empty());
        drop(store);
        // The pruned list is what is on disk, so it stays pruned.
        let store = RoomStore::open(&dir).unwrap();
        assert!(store.rooms.saved.get("1").unwrap().is_empty());
        assert!(store.saved_rooms(1).is_empty());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn the_member_permission_notifications_use_the_permission_attribute() {
        // The client reads a member's permission from 0x13; 0x12 is the
        // permission the account itself holds.
        let msg = member_permission(&did(4), 7, PERM_MODERATOR);
        assert_eq!(msg.kind, K_MEMBER_PERMISSION);
        let attrs = raw_attributes(&msg);
        assert_eq!(attrs.get(&A_PERMISSION_LIST), Some(&AttrValue::Int(7)));
        assert_eq!(attrs.get(&A_MEMBER_PERMISSION), Some(&AttrValue::Int(PERM_MODERATOR)));
        assert!(attrs.get(&A_PERMISSION).is_none());

        let msg = default_permission(&did(4), PERM_NORMAL);
        let attrs = raw_attributes(&msg);
        assert_eq!(attrs.get(&A_MEMBER_PERMISSION), Some(&AttrValue::Int(PERM_NORMAL)));
        assert!(attrs.get(&A_PERMISSION).is_none());
    }

    #[test]
    fn the_join_info_carries_every_attribute_exactly_once() {
        let room = sample_room("Lounge", 1);
        let msg = join_info(&did(4), 1, RESULT_SUCCESS, PERM_ADMIN, Some(&room));
        let attrs = raw_attributes(&msg);
        // The client walks the attributes in order and stops at the first
        // one that is missing, so a duplicated attribute would leave it
        // reading the empty default instead of the room's values.
        assert_eq!(attrs.get(&A_ROOM_NAME), Some(&AttrValue::Str("Lounge".into())));
        assert_eq!(attrs.get(&A_ACCESS), Some(&AttrValue::Int(ACCESS_PUBLIC)));
        assert_eq!(attrs.get(&A_ROOM_TYPE), Some(&AttrValue::Int(1)));
        assert_eq!(attrs.get(&A_SECURE), Some(&AttrValue::Byte(0)));
        let count = msg.attrs.iter().filter(|a| a.raw_name && a.name == [A_ROOM_NAME as u8]).count();
        assert_eq!(count, 1);
        let count = msg.attrs.iter().filter(|a| a.raw_name && a.name == [A_ACCESS as u8]).count();
        assert_eq!(count, 1);
    }

    #[test]
    fn the_room_summary_carries_three_parallel_lists() {
        let room = sample_room("Lounge", 1);
        let msg = persistent_infos(&[&room]);
        assert_eq!(msg.kind, K_PERSISTENT_INFOS);
        let attrs = raw_attributes(&msg);
        match attrs.get(&A_DID) {
            Some(AttrValue::ListDid(dids)) => assert_eq!(dids, &vec![did(4)]),
            other => panic!("expected a list of room identifiers, got {:?}", other),
        }
        match attrs.get(&A_ROOM_TYPE) {
            Some(AttrValue::ListInt(types)) => assert_eq!(types, &vec![1]),
            other => panic!("expected a list of room types, got {:?}", other),
        }
        match attrs.get(&A_ROOM_NAME) {
            Some(AttrValue::ListStr(names)) => assert_eq!(names, &vec!["Lounge".to_string()]),
            other => panic!("expected a list of room names, got {:?}", other),
        }
    }
}
