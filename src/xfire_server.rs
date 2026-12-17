//! Experimental Xfire 1.x protocol service for the RetroWeb Messenger bridge.
//! Loopback and routed PPP are enabled by default. Xfire is an unencrypted
//! legacy protocol; use an isolated network and throwaway passwords.
//!
//! Implementation notes and attribution: the wire format and an emulated
//! server were documented and implemented by the PFire project (MIT license,
//! github.com/darcymiranda/PFire) after the XFire protocol specification by
//! Iain McGinniss (2007). This is an independent reimplementation for
//! interoperability; no PFire code is copied.
use crate::{
    aim_identity::AimNames,
    bots,
    config::AppState,
    messenger::XfireEvent,
    xfire_auth,
    xfire_rooms,
    xfire_store::XfireStore,
    xfire_wire::{AttrValue, XAttr, XMessage},
};
use anyhow::{bail, Context, Result};
use openssl::rand::rand_bytes;
use std::{
    collections::HashMap,
    io,
    net::SocketAddr,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{tcp::OwnedWriteHalf, TcpListener, TcpStream},
    sync::{mpsc, Mutex},
};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

pub(crate) enum Outbound {
    Message(XMessage),
    Close,
}

#[derive(Clone)]
struct SessionEntry {
    tx: mpsc::Sender<Outbound>,
    sid: [u8; 16],
    generation: u64,
}

struct Session {
    email: Option<String>,
    userid: i32,
    sid: [u8; 16],
    generation: u64,
    conn_generation: u64,
    challenge: Option<String>,
    remote_ip: i32,
    imindex: u32,
    active: Arc<AtomicBool>,
    bot_session: String,
    seen: HashMap<String, bool>,
    closing: bool,
}
impl Session {
    fn new(remote_ip: i32) -> Self {
        Self {
            email: None,
            userid: 0,
            sid: [0; 16],
            generation: 0,
            conn_generation: 0,
            challenge: None,
            remote_ip,
            imindex: 0,
            active: Arc::new(AtomicBool::new(true)),
            bot_session: String::new(),
            seen: HashMap::new(),
            closing: false,
        }
    }
    fn next_imindex(&mut self) -> i32 {
        self.imindex = self.imindex.wrapping_add(1).max(1);
        self.imindex as i32
    }
}

struct Server {
    state: Arc<AppState>,
    names: Mutex<AimNames>,
    store: Mutex<XfireStore>,
    local: Arc<crate::xfire_local::LocalAccounts>,
    sessions: Mutex<HashMap<String, SessionEntry>>,
    synthetic: Mutex<HashMap<String, [u8; 16]>>,
    /// Persistent chat rooms. Membership lives here, not in the clients.
    rooms: Mutex<xfire_rooms::RoomStore>,
    data: PathBuf,
}

fn mint_sid() -> [u8; 16] {
    loop {
        let mut sid = [0; 16];
        if rand_bytes(&mut sid).is_ok() && sid != [0; 16] {
            return sid;
        }
    }
}

/// Mint a fresh room identifier. A room identifier is 21 bytes, the same
/// shape as a session id plus one extra byte.
fn mint_did() -> xfire_rooms::RoomId {
    loop {
        let mut did = [0; 21];
        if rand_bytes(&mut did).is_ok() && !xfire_rooms::is_zero_id(&did) {
            return did;
        }
    }
}

fn ip_to_int(ip: std::net::IpAddr) -> i32 {
    match ip {
        std::net::IpAddr::V4(v4) => i32::from_le_bytes(v4.octets()),
        std::net::IpAddr::V6(_) => 0,
    }
}

/// Fallback display name for contacts whose identity was never allocated;
/// alphanumerics so it is always a valid Xfire name.
fn fallback_name(email: &str) -> String {
    let local = email.split('@').next().unwrap_or("x");
    let mut name: String = local
        .bytes()
        .filter(|b| b.is_ascii_alphanumeric())
        .map(|b| (b as char).to_ascii_lowercase())
        .take(16)
        .collect();
    if !name.as_bytes().first().is_some_and(u8::is_ascii_alphabetic) {
        name.insert(0, 'x');
    }
    if name.len() < 3 {
        name.truncate(0);
        name.push_str("xxx");
    }
    name
}

fn friend_list_message(view: &[(i32, String, String)]) -> XMessage {
    XMessage::new(131)
        .attr(XAttr::text(
            "userid",
            AttrValue::ListInt(view.iter().map(|v| v.0).collect()),
        ))
        .attr(XAttr::text(
            "friends",
            AttrValue::ListStr(view.iter().map(|v| v.1.clone()).collect()),
        ))
        .attr(XAttr::text(
            "nick",
            AttrValue::ListStr(view.iter().map(|v| v.2.clone()).collect()),
        ))
}

fn friends_session_assign(uids: Vec<i32>, sids: Vec<[u8; 16]>) -> XMessage {
    XMessage::new(132)
        .attr(XAttr::text("userid", AttrValue::ListInt(uids)))
        .attr(XAttr::text("sid", AttrValue::ListSid(sids)))
        .attr(XAttr::raw(0x0b, AttrValue::Byte(0)))
}

fn chat_message(sid: [u8; 16], _imindex: i32, entries: Vec<(String, AttrValue)>) -> XMessage {
    XMessage::new(133)
        .attr(XAttr::text("sid", AttrValue::Sid(sid)))
        .attr(XAttr::text("peermsg", AttrValue::StringMap(entries)))
}

fn chat_content(sid: [u8; 16], imindex: i32, text: &str) -> XMessage {
    chat_message(
        sid,
        imindex,
        vec![
            ("msgtype".into(), AttrValue::Int(0)),
            ("imindex".into(), AttrValue::Int(imindex)),
            ("im".into(), AttrValue::Str(text.chars().take(1400).collect())),
        ],
    )
}

impl Server {
    fn new(state: Arc<AppState>) -> Result<Arc<Self>> {
        let data = state.data_dir.clone();
        Ok(Arc::new(Self {
            state,
            names: Mutex::new(AimNames::open(&data)?),
            store: Mutex::new(XfireStore::open(&data)?),
            local: Arc::new(crate::xfire_local::LocalAccounts::open(&data)?),
            sessions: Mutex::new(HashMap::new()),
            synthetic: Mutex::new(HashMap::new()),
            rooms: Mutex::new(xfire_rooms::RoomStore::open(&data)?),
            data,
        }))
    }
    async fn refresh(&self) -> Result<()> {
        let mut all = self.state.mail_store.aim_account_emails().await;
        let bots = self.state.bots.list().await;
        for bot in &bots {
            if all.iter().any(|e| e.eq_ignore_ascii_case(&bot.email)) {
                bail!("Xfire identity is both a user and a bot: {}", bot.email)
            }
        }
        all.extend(bots.into_iter().map(|b| b.email));
        all.push("echo@hotmail.com".into());
        self.names.lock().await.reconcile(all.iter().map(String::as_str))
    }
    /// True when the identity belongs to a standalone Xfire account
    /// (`<name>@xfire.local`) rather than to a mail/AIM account.
    fn is_local(email: &str) -> bool {
        crate::xfire_local::is_local_identity(email)
    }
    /// Shared contact list for mail identities, local contact list for
    /// standalone Xfire identities.
    async fn contacts_of(&self, me: &str) -> Vec<String> {
        if Self::is_local(me) {
            self.local.contacts(me).await
        } else {
            self.state.mail_store.messenger_contacts(me).await
        }
    }
    async fn add_contact(&self, me: &str, contact: &str) {
        if Self::is_local(me) {
            if let Err(e) = self.local.add_contact(me, contact).await {
                tracing::warn!(%me, %contact, %e, "standalone contact add failed");
            }
        } else if let Err(e) = self.state.mail_store.update_messenger_profile(me, None, Some(contact)).await {
            tracing::warn!(%me, %contact, %e, "contact add failed");
        }
    }
    async fn remove_contact(&self, me: &str, contact: &str) {
        if Self::is_local(me) {
            let _ = self.local.remove_contact(me, contact).await;
        } else {
            let _ = self.state.mail_store.remove_messenger_contact(me, contact).await;
        }
    }
    /// Resolve a login name to an identity: AIM identities first (mail
    /// accounts, bots, echo), then standalone Xfire accounts. Standalone
    /// names share the namespace and are rejected at creation time if an AIM
    /// allocation exists.
    async fn resolve_name(&self, key: &str) -> Option<String> {
        if let Some(email) = self.names.lock().await.email(key).map(str::to_owned) {
            return Some(email);
        }
        if self.local.inner_for(key).await.is_some() {
            return Some(crate::xfire_local::local_identity(key));
        }
        None
    }
    async fn uid(&self, email: &str) -> Result<i32> {
        self.store.lock().await.user_id(email)
    }
    async fn nick_of(&self, email: &str) -> Option<String> {
        self.store.lock().await.nick(email)
    }
    async fn sid_for(&self, email: &str) -> [u8; 16] {
        let key = email.to_ascii_lowercase();
        if let Some(entry) = self.sessions.lock().await.get(&key) {
            return entry.sid;
        }
        let mut synthetic = self.synthetic.lock().await;
        *synthetic.entry(key).or_insert_with(mint_sid)
    }
    async fn email_for_sid(&self, sid: &[u8; 16]) -> Option<String> {
        if sid == &[0; 16] {
            return None;
        }
        {
            let sessions = self.sessions.lock().await;
            if let Some((email, _)) = sessions.iter().find(|(_, entry)| &entry.sid == sid) {
                return Some(email.clone());
            }
        }
        let synthetic = self.synthetic.lock().await;
        synthetic
            .iter()
            .find(|(_, value)| *value == sid)
            .map(|(email, _)| email.clone())
    }
    async fn send_to(&self, email: &str, message: XMessage) -> bool {
        let tx = self
            .sessions
            .lock()
            .await
            .get(&email.to_ascii_lowercase())
            .map(|entry| entry.tx.clone());
        match tx {
            Some(tx) => tx.try_send(Outbound::Message(message)).is_ok(),
            None => false,
        }
    }
    async fn friend_states(&self, me: &str) -> Vec<(String, bool)> {
        let contacts = self.contacts_of(me).await;
        let live: Vec<String> = self.sessions.lock().await.keys().cloned().collect();
        let mut out = Vec::with_capacity(contacts.len());
        for contact in contacts {
            let online = contact == "echo@hotmail.com"
                || live.contains(&contact)
                || self.state.bots.get(&contact).await.is_some()
                || self.state.messenger.aim_is_online(&contact).await;
            out.push((contact, online));
        }
        out
    }
    async fn online_friend_assigns(&self, me: &str) -> (Vec<i32>, Vec<[u8; 16]>) {
        let mut uids = Vec::new();
        let mut sids = Vec::new();
        for (contact, online) in self.friend_states(me).await {
            if !online {
                continue;
            }
            match self.uid(&contact).await {
                Ok(uid) => {
                    uids.push(uid);
                    sids.push(self.sid_for(&contact).await);
                }
                Err(_) => continue,
            }
        }
        (uids, sids)
    }
    async fn contacts_view(&self, me: &str) -> Result<Vec<(i32, String, String)>> {
        let contacts = self.contacts_of(me).await;
        let mut store = self.store.lock().await;
        let names = self.names.lock().await;
        let mut out = Vec::with_capacity(contacts.len());
        for contact in contacts {
            // Present the same alias the AIM and MSN bridges present, so a
            // contact looks identical on every wire.
            let name = names
                .display_name(&contact)
                .or_else(|| names.screen_name(&contact).map(str::to_owned))
                .unwrap_or_else(|| fallback_name(&contact));
            let nick = store.nick(&contact).unwrap_or_else(|| name.clone());
            let id = store.user_id(&contact)?;
            out.push((id, name, nick));
        }
        Ok(out)
    }
    async fn notify_friends_presence(&self, me: &str, me_uid: i32, me_sid: [u8; 16], online: bool) {
        let sid = if online { me_sid } else { [0; 16] };
        for contact in self.contacts_of(me).await {
            // Only live Xfire sessions need an explicit nudge; MSN/AIM track
            // presence through their own bridges.
            if self.sessions.lock().await.contains_key(&contact) {
                self.send_to(&contact, friends_session_assign(vec![me_uid], vec![sid]))
                    .await;
            }
        }
    }
    async fn send_friends_refresh(&self, email: &str) {
        match self.contacts_view(email).await {
            Ok(view) => {
                self.send_to(email, friend_list_message(&view)).await;
            }
            Err(e) => tracing::debug!(%e, "Xfire friends refresh failed"),
        }
    }
    fn built_name(names: &AimNames, email: &str) -> String {
        names
            .display_name(email)
            .or_else(|| names.screen_name(email).map(str::to_owned))
            .unwrap_or_else(|| fallback_name(email))
    }
    /// The alias this identity is presented under everywhere: the readable
    /// `msn` suffixed alias when one was allocated, otherwise the primary
    /// screen name.
    async fn display_name_of(&self, email: &str) -> String {
        let names = self.names.lock().await;
        names
            .display_name(email)
            .or_else(|| names.screen_name(email).map(str::to_owned))
            .unwrap_or_else(|| fallback_name(email))
    }
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid Xfire packet")
}

/// Drop repeated session ids from a group list, keeping the first
/// occurrence's order. A peer must receive an addressed message exactly
/// once even when the client lists the same id twice.
fn dedup_sids(sids: Vec<[u8; 16]>) -> Vec<[u8; 16]> {
    let mut seen: Vec<[u8; 16]> = Vec::with_capacity(sids.len());
    for sid in sids {
        if !seen.contains(&sid) {
            seen.push(sid);
        }
    }
    seen
}

struct Writer {
    stream: OwnedWriteHalf,
}
impl Writer {
    async fn send(&mut self, message: &XMessage) -> io::Result<()> {
        let frame = message.encode().map_err(|_| invalid())?;
        self.stream.write_all(&frame).await
    }
}

async fn reader(mut stream: tokio::net::tcp::OwnedReadHalf, tx: mpsc::Sender<XMessage>) {
    loop {
        let mut size_buf = [0; 2];
        if stream.read_exact(&mut size_buf).await.is_err() {
            break;
        }
        let size = u16::from_le_bytes(size_buf) as usize;
        // Smallest legal frame: size prefix(2) + kind(2) + attribute count(1).
        if size < 5 {
            break;
        }
        let mut body = vec![0; size - 2];
        if stream.read_exact(&mut body).await.is_err() {
            break;
        }
        let mut frame = Vec::with_capacity(size);
        frame.extend_from_slice(&size_buf);
        frame.extend_from_slice(&body);
        match XMessage::decode(&frame) {
            Ok(Some((message, _))) => {
                if tx.send(message).await.is_err() {
                    break;
                }
            }
            Ok(None) => {
                tracing::debug!(size = size, "skipping trailing bytes on Xfire frame");
            }
            Err(e) => {
                // Keep the session alive: drop the frame, log it, and read
                // the next one. The size prefix still delimits the stream,
                // so framing stays in sync.
                tracing::warn!(error = ?e, size = size, "undecodable Xfire frame; skipping");
            }
        }
    }
}

async fn send_login_failure(w: &mut Writer) -> Result<()> {
    w.send(&XMessage::new(129).attr(XAttr::text("reason", AttrValue::Int(0))))
        .await?;
    Ok(())
}

async fn login_request(
    s: &Server,
    w: &mut Writer,
    session: &mut Session,
    message: &XMessage,
    outbound_tx: &mpsc::Sender<Outbound>,
    event_rx: &mut Option<mpsc::Receiver<XfireEvent>>,
) -> Result<()> {
    if session.email.is_some() {
        return Ok(());
    }
    let result: Result<bool> = async {
        let name = message.attr_value("name").and_then(AttrValue::as_str).map(String::from);
        let password = message.attr_value("password").and_then(AttrValue::as_str).map(String::from);
        let challenge = session.challenge.take();
        let (Some(name), Some(password), Some(challenge)) = (name, password, challenge) else {
            return Ok(false);
        };
        let Some(key) = xfire_auth::name_key(&name) else {
            return Ok(false);
        };
        // Resolve the identity: AIM identities first (mail accounts, bots,
        // echo); standalone Xfire accounts second. Standalone names are
        // rejected at creation time if an AIM allocation exists, so the
        // namespace stays unambiguous.
        let (email, candidates): (String, Vec<(String, String)>) = if let Some(email) =
            s.names.lock().await.email(&key).map(str::to_owned)
        {
            let mut candidates = Vec::new();
            if let Some((salt, account_hash)) = s.state.mail_store.aim_account_auth_state(&email).await {
                // Check both verifiers without leaking which path matched.
                if let Some(c) = xfire_auth::lookup_shared(&s.data, &email, &salt, &account_hash) {
                    candidates.push(c);
                }
                if let Some(c) = xfire_auth::lookup(&s.data, &email, &salt) {
                    candidates.push(c);
                }
            }
            (email, candidates)
        } else if let Some(inner) = s.local.inner_for(&key).await {
            (crate::xfire_local::local_identity(&key), vec![(key.clone(), inner)])
        } else {
            return Ok(false);
        };
        let mut valid = false;
        for (stored_name, inner) in &candidates {
            valid |= xfire_auth::name_matches(stored_name, &key)
                && xfire_auth::verify(inner, &challenge, &password);
        }
        if !valid {
            tracing::info!(account_found = true, accepted = false, "Xfire sign-in attempt");
            return Ok(false);
        }
        tracing::info!(accepted = true, "Xfire sign-in accepted");
        let userid = s.uid(&email).await?;
        let sid = mint_sid();
        let generation = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let (conn_generation, receiver) =
            s.state.messenger.xfire_connect(&email, &s.state.mail_store).await;
        let old = s.sessions.lock().await.insert(
            email.clone(),
            SessionEntry {
                tx: outbound_tx.clone(),
                sid,
                generation,
            },
        );
        if let Some(old) = old {
            // A replaced session is closed; its writer sees Outbound::Close.
            let _ = old.tx.try_send(Outbound::Close);
        }
        session.email = Some(email.clone());
        session.userid = userid;
        session.sid = sid;
        session.generation = generation;
        session.conn_generation = conn_generation;
        session.bot_session = format!("xfire:{email}:{generation}");
        *event_rx = Some(receiver);

        let nick = match s.nick_of(&email).await {
            Some(nick) => nick,
            None => {
                let names = s.names.lock().await;
                Server::built_name(&names, &email)
            }
        };
        w.send(&XMessage::new(130)
            .attr(XAttr::text("userid", AttrValue::Int(userid)))
            .attr(XAttr::text("sid", AttrValue::Sid(sid)))
            .attr(XAttr::text("nick", AttrValue::Str(nick)))
            .attr(XAttr::text("status", AttrValue::Int(0)))
            .attr(XAttr::text("dlset", AttrValue::Str(String::new())))
            .attr(XAttr::text("p2pset", AttrValue::Str(String::new())))
            .attr(XAttr::text("clntset", AttrValue::Str(String::new())))
            .attr(XAttr::text("minrect", AttrValue::Int(1)))
            .attr(XAttr::text("maxrect", AttrValue::Int(164867)))
            .attr(XAttr::text("ctry", AttrValue::Int(0)))
            .attr(XAttr::text("n1", AttrValue::Int(0)))
            .attr(XAttr::text("n2", AttrValue::Int(0)))
            .attr(XAttr::text("n3", AttrValue::Int(0)))
            .attr(XAttr::text("pip", AttrValue::Int(session.remote_ip)))
            .attr(XAttr::text("salt", AttrValue::Str(challenge.clone())))
            // Constant shipped by the client; harmless to echo back.
            .attr(XAttr::text("reason", AttrValue::Str("Mq_P8Ad3aMEUvFinw0ceu6FITnZTWXxg46XU8xHW".into()))))
        .await?;
        // Pending friend invites, mirroring the challenge-response login.
        let invites = s.store.lock().await.pending_invites(&email);
        for invite in invites {
            let from_name = {
                let names = s.names.lock().await;
                Server::built_name(&names, &invite.from)
            };
            let from_nick = s.nick_of(&invite.from).await.unwrap_or_else(|| from_name.clone());
            w.send(&XMessage::new(138)
                .attr(XAttr::text("name", AttrValue::ListStr(vec![from_name])))
                .attr(XAttr::text("nick", AttrValue::ListStr(vec![from_nick])))
                .attr(XAttr::text("msg", AttrValue::ListStr(vec![invite.message.clone()]))))
            .await?;
        }
        // Tell live Xfire friends I came online.
        s.notify_friends_presence(&email, userid, sid, true).await;
        Ok(true)
    }
    .await;
    match result {
        Ok(true) => Ok(()),
        Ok(false) => send_login_failure(w).await,
        Err(e) => Err(e),
    }
}

async fn send_flurry(s: &Server, w: &mut Writer, email: &str, userid: i32) -> Result<()> {
    // Eagerly fold this account's AIM buddies into the shared contact list so
    // AIM-synced friends appear in the friends list without any AIM session.
    {
        let disk = crate::aim_sync::feedbag_from_disk(&s.data);
        let items = disk
            .get(email)
            .or_else(|| disk.get(&email.to_ascii_lowercase()))
            .cloned()
            .unwrap_or_default();
        if !items.is_empty() {
            let names = s.names.lock().await;
            let merged = crate::aim_sync::migrate_account_once(
                &s.data,
                &names,
                &s.state.mail_store,
                email,
                &items,
            )
            .await;
            if merged > 0 {
                tracing::info!(%email, merged, "Xfire login: merged AIM buddies into the shared contact list");
            }
        }
    }
    // Client preferences
    let prefs = s.store.lock().await.prefs(email);
    w.send(&XMessage::new(141).attr(XAttr::raw(
        0x4c,
        AttrValue::IntMap(prefs.into_iter().map(|(k, v)| (k as i32, AttrValue::Str(v))).collect()),
    )))
    .await?;
    // Groups: MSNP group "0" is the default Buddies group, matching the
    // Xfire convention of a default group.
    let (groups, assignments) = s.state.mail_store.messenger_group_snapshot(email).await;
    let mut extra: Vec<(u32, String)> = groups
        .iter()
        .filter_map(|(k, v)| k.parse::<u32>().ok().map(|id| (id, v.clone())))
        .filter(|(id, _)| *id != 0)
        .collect();
    extra.sort_by_key(|(id, _)| *id);
    let mut ids = vec![0];
    let mut names = vec!["Buddies".to_string()];
    for (id, name) in extra {
        ids.push(id as i32);
        names.push(name.chars().take(61).collect());
    }
    w.send(&XMessage::new(151)
        .attr(XAttr::raw(0x19, AttrValue::ListInt(ids)))
        .attr(XAttr::raw(0x1a, AttrValue::ListStr(names))))
    .await?;
    // Group assignment pairs (userid, groupid) in the same order as contacts.
    let contacts = s.contacts_of(email).await;
    let view = s.contacts_view(email).await?;
    let id_by_email: HashMap<&String, i32> = contacts
        .iter()
        .zip(view.iter())
        .map(|(c, (id, _, _))| (c, *id))
        .collect();
    let mut pair_user = Vec::with_capacity(view.len());
    let mut pair_group = Vec::with_capacity(view.len());
    for contact in &contacts {
        let Some(id) = id_by_email.get(contact) else { continue };
        // Xfire wants one (userid, groupid) pair per membership.
        let mut gids: Vec<i32> = assignments
            .get(contact)
            .map(|g| g.iter().filter_map(|g| g.parse::<u32>().ok()).map(|g| g as i32).collect())
            .unwrap_or_default();
        if gids.is_empty() {
            gids.push(0);
        } else {
            gids.sort_unstable();
            gids.dedup();
        }
        for gid in gids {
            pair_user.push(*id);
            pair_group.push(gid);
        }
    }
    w.send(&XMessage::new(152)
        .attr(XAttr::raw(0x01, AttrValue::ListInt(pair_user)))
        .attr(XAttr::raw(0x19, AttrValue::ListInt(pair_group))))
    .await?;
    // Known game servers: none; client tolerates empty lists.
    w.send(&XMessage::new(148)
        .attr(XAttr::text("max", AttrValue::Int(25)))
        .attr(XAttr::text("gameid", AttrValue::ListInt(vec![])))
        .attr(XAttr::text("gip", AttrValue::ListInt(vec![])))
        .attr(XAttr::text("gport", AttrValue::ListInt(vec![]))))
    .await?;
    // The rooms this account saved. The client asks for their details
    // right after this, so the list only has to carry the identifiers.
    let saved_dids: Vec<[u8; 21]> = {
        let rooms = s.rooms.lock().await;
        rooms
            .saved_rooms(userid)
            .iter()
            .filter_map(|room| xfire_rooms::parse_id(&room.did))
            .collect()
    };
    w.send(&XMessage::new(155).attr(XAttr::raw(0x04, AttrValue::ListDid(saved_dids))))
        .await?;
    // Buddy list, then who in it is online right now.
    w.send(&friend_list_message(&view)).await?;
    let (uids, sids) = s.online_friend_assigns(email).await;
    w.send(&friends_session_assign(uids, sids)).await?;
    Ok(())
}

async fn handle_chat(s: &Server, w: &mut Writer, session: &mut Session, message: &XMessage) -> Result<()> {
    let Some(me) = session.email.clone() else {
        return Ok(());
    };
    // A one-to-one chat carries a single session id. A group chat carries a
    // list of session ids and the server fans the message out to every
    // member of the group.
    let targets: Vec<[u8; 16]> = match message.attr_value("sid") {
        Some(AttrValue::Sid(sid)) => vec![*sid],
        Some(AttrValue::ListSid(sids)) => sids.clone(),
        _ => return Ok(()),
    };
    if targets.is_empty() {
        return Ok(());
    }
    // A client may list the same session id twice. Every addressed peer
    // must receive the message exactly once, so drop duplicate ids before
    // fanning out and keep the first occurrence's order.
    let targets = dedup_sids(targets);
    let Some(map) = message.attr_value("peermsg").cloned() else {
        return Ok(());
    };
    let msgtype = map
        .string_map_byte("msgtyp")
        .or_else(|| map.string_map_byte("msgtype"));
    let Some(msgtype) = msgtype else {
        return Ok(());
    };
    for target_sid in targets {
        let Some(target) = s.email_for_sid(&target_sid).await else {
            tracing::debug!("Xfire chat to unknown session id");
            continue;
        };
        let target_is_xfire = s.sessions.lock().await.contains_key(&target);
        match msgtype {
            0 => {
                let text = map.string_map_str("im").map(str::trim).filter(|t| !t.is_empty()).map(String::from);
                let Some(text) = text else { continue };
                if target == "echo@hotmail.com" {
                    let sid = s.sid_for(&target).await;
                    let idx = session.next_imindex();
                    w.send(&chat_content(sid, idx, &text)).await?;
                    continue;
                }
                if s.state.bots.get(&target).await.is_some() {
                    let sid = s.sid_for(&target).await;
                    let active = session.active.clone();
                    match s
                        .state
                        .bots
                        .reply_in_messenger_session(&target, &me, &text, &session.bot_session, &active)
                        .await
                    {
                        Ok(reply) if active.load(Ordering::Acquire) => {
                            let idx = session.next_imindex();
                            w.send(&chat_content(sid, idx, &reply)).await?;
                        }
                        Ok(_) => {}
                        Err(_) => {
                            let idx = session.next_imindex();
                            w.send(&chat_content(sid, idx, bots::UNAVAILABLE_REPLY)).await?;
                        }
                    }
                    continue;
                }
                if target_is_xfire {
                    let client_idx = map.string_map_int("imindex").unwrap_or(0);
                    s.send_to(
                        &target,
                        chat_message(
                            session.sid,
                            client_idx,
                            vec![
                                ("msgtype".into(), AttrValue::Int(0)),
                                ("imindex".into(), AttrValue::Int(client_idx)),
                                ("im".into(), AttrValue::Str(text)),
                            ],
                        ),
                    )
                    .await;
                    continue;
                }
                if !s.state.messenger.xfire_send(&me, &target, &text, &s.state.mail_store).await {
                    tracing::debug!(%target, "Xfire chat undeliverable");
                }
            }
            1 | 3 => {
                // Acknowledgement and typing notification: forward untouched.
                if target_is_xfire {
                    let entries = match &map {
                        AttrValue::StringMap(entries) => entries.clone(),
                        _ => continue,
                    };
                    s.send_to(&target, chat_message(session.sid, 0, entries)).await;
                }
            }
            2 => {
                // Client information: answer with our own details.
                if target_is_xfire {
                    s.send_to(
                        &target,
                        chat_message(
                            session.sid,
                            0,
                            vec![
                                ("msgtype".into(), AttrValue::Int(2)),
                                ("ip".into(), AttrValue::Int(session.remote_ip)),
                                ("port".into(), AttrValue::Int(50_000)),
                                ("localip".into(), AttrValue::Int(session.remote_ip)),
                                ("localport".into(), AttrValue::Int(50_000)),
                                ("status".into(), AttrValue::Int(0)),
                                ("salt".into(), AttrValue::Str("00000000000000000000000000000000".into())),
                            ],
                        ),
                    )
                    .await;
                }
            }
            _ => {}
        }
    }
    Ok(())
}

/// The identities behind a room's members, minus the excluded one.
async fn room_member_emails(
    s: &Server,
    room: &xfire_rooms::Room,
    exclude: i32,
) -> Vec<String> {
    let store = s.store.lock().await;
    let mut out: Vec<String> = Vec::with_capacity(room.members.len());
    for member in &room.members {
        if member.userid == exclude {
            continue;
        }
        if let Some(email) = store.email_for_id(member.userid) {
            if !out.contains(&email) {
                out.push(email);
            }
        }
    }
    out
}

/// Send a notification to every member of a room except one.
async fn broadcast_to_room(
    s: &Server,
    room: &xfire_rooms::Room,
    exclude: i32,
    message: XMessage,
) {
    for email in room_member_emails(s, room, exclude).await {
        s.send_to(&email, message.clone()).await;
    }
}

/// Add a member to a room the server keeps.
async fn add_room_member(
    s: &Server,
    did: &xfire_rooms::RoomId,
    userid: i32,
    name: &str,
    nick: &str,
    permission: i32,
) -> bool {
    let mut rooms = s.rooms.lock().await;
    let Some(room) = rooms.get_mut(did) else {
        return false;
    };
    if room.is_member(userid) {
        return true;
    }
    if room.members.len() >= xfire_rooms::MEMBERS_MAX {
        return false;
    }
    room.members.push(xfire_rooms::RoomMember {
        userid,
        name: name.to_owned(),
        nick: nick.to_owned(),
        permission,
    });
    let _ = rooms.save();
    true
}

/// Deliver a room message to every member of the room.
///
/// Members that are on the Xfire wire get the room notification (kind 355).
/// Members that are only reachable over another protocol get the text over
/// that protocol, the way the transient addressed groups work.
async fn deliver_room_message(
    s: &Server,
    room: &xfire_rooms::Room,
    did: &xfire_rooms::RoomId,
    sender_email: &str,
    sender_uid: i32,
    text: &str,
) {
    let notice = xfire_rooms::room_message(did, sender_uid, text);
    let mirrored = format!("[{}] {}", room.name, text);
    for member in &room.members {
        if member.userid == sender_uid {
            continue;
        }
        let Some(email) = s.store.lock().await.email_for_id(member.userid) else {
            continue;
        };
        if s.sessions.lock().await.contains_key(&email) {
            s.send_to(&email, notice.clone()).await;
        } else {
            s.state
                .messenger
                .xfire_send(sender_email, &email, &mirrored, &s.state.mail_store)
                .await;
        }
    }
}

/// Handle one kind-25 room command.
///
/// The command code lives in the `climsg` attribute and the arguments in the
/// integer-keyed `msg` attribute map; see `docs/XFIRE-ROOMS.md`.
async fn handle_room_request(
    s: &Server,
    w: &mut Writer,
    session: &mut Session,
    message: &XMessage,
) -> Result<()> {
    use xfire_rooms::*;
    let Some(me) = session.email.clone() else {
        return Ok(());
    };
    let Some(req) = parse_request(message) else {
        tracing::debug!("malformed Xfire room request ignored");
        return Ok(());
    };
    let my_uid = session.userid;
    let my_name = s.display_name_of(&me).await;
    let my_nick = s.nick_of(&me).await.unwrap_or_else(|| my_name.clone());

    match req.command {
        // Create a room or join an existing one.
        CMD_CREATE_JOIN => {
            let requested = req.did.unwrap_or([0u8; 21]);
            let supplied = req.password.clone().unwrap_or_default();
            let wanted_name = req.name.clone().unwrap_or_default();

            enum Outcome {
                Ready {
                    did: RoomId,
                    room: Room,
                    permission: i32,
                    joined: bool,
                },
                PasswordRequired(RoomId),
                WrongPassword(RoomId),
                Full(RoomId),
            }

            let outcome = {
                let mut rooms = s.rooms.lock().await;
                let existing = rooms.get(&requested).cloned();
                match existing {
                    Some(room) => {
                        if room.has_password() {
                            if supplied.is_empty() {
                                Outcome::PasswordRequired(requested)
                            } else if !room.check_password(&supplied) {
                                Outcome::WrongPassword(requested)
                            } else {
                                Outcome::Ready {
                                    did: requested,
                                    room: room.clone(),
                                    permission: join_permission(&room, my_uid),
                                    joined: true,
                                }
                            }
                        } else {
                            Outcome::Ready {
                                did: requested,
                                room: room.clone(),
                                permission: join_permission(&room, my_uid),
                                joined: true,
                            }
                        }
                    }
                    None => {
                        // No such room: this is a request to create one. The
                        // client sends an all-zero identifier when it wants
                        // the server to pick one.
                        let did = if is_zero_id(&requested) {
                            mint_did()
                        } else {
                            requested
                        };
                        let name = if wanted_name.trim().is_empty() {
                            my_name.clone()
                        } else {
                            clamp_name(wanted_name.trim())
                        };
                        let mut room = Room {
                            did: hex_id(&did),
                            name,
                            motd: String::new(),
                            owner: my_uid,
                            members: vec![RoomMember {
                                userid: my_uid,
                                name: my_name.clone(),
                                nick: my_nick.clone(),
                                permission: PERM_ADMIN,
                            }],
                            default_permission: PERM_NORMAL,
                            access: ACCESS_PUBLIC,
                            silenced: false,
                            show_join_leave: true,
                            password_hash: String::new(),
                            created: xfire_rooms::now_unix(),
                        };
                        if !supplied.is_empty() {
                            room.set_password(&supplied);
                        }
                        match rooms.insert(room.clone()) {
                            Ok(()) => Outcome::Ready {
                                did,
                                room,
                                permission: PERM_ADMIN,
                                joined: false,
                            },
                            Err(e) => {
                                tracing::warn!(%e, "could not create Xfire room");
                                Outcome::Full(did)
                            }
                        }
                    }
                }
            };

            match outcome {
                Outcome::Ready {
                    did,
                    mut room,
                    permission,
                    joined,
                } => {
                    // Add the member to the room the server keeps, and
                    // remember the joiner's nickname.
                    {
                        let mut rooms = s.rooms.lock().await;
                        if let Some(stored) = rooms.get_mut(&did) {
                            match stored.members.iter_mut().find(|m| m.userid == my_uid) {
                                Some(existing) => {
                                    existing.nick = my_nick.clone();
                                    existing.name = my_name.clone();
                                    existing.permission = permission;
                                }
                                None => {
                                    if stored.members.len() < MEMBERS_MAX {
                                        stored.members.push(RoomMember {
                                            userid: my_uid,
                                            name: my_name.clone(),
                                            nick: my_nick.clone(),
                                            permission,
                                        });
                                    }
                                }
                            }
                            room = stored.clone();
                            if let Err(e) = rooms.save() {
                                tracing::warn!(%e, "could not persist Xfire room");
                            }
                        }
                    }
                    w.send(&join_info(
                        &did,
                        req.request_index,
                        RESULT_SUCCESS,
                        permission,
                        Some(&room),
                    ))
                    .await?;
                    // The joining client learns who is in the room.
                    w.send(&room_info(&room, &did)).await?;
                    if joined {
                        // Everybody else hears about the new member.
                        let notice = user_joined(
                            &did,
                            &RoomMember {
                                userid: my_uid,
                                name: my_name.clone(),
                                nick: my_nick.clone(),
                                permission,
                            },
                        );
                        broadcast_to_room(s, &room, my_uid, notice).await;
                    }
                }
                Outcome::PasswordRequired(did) => {
                    w.send(&join_info(
                        &did,
                        req.request_index,
                        RESULT_PASSWORD_REQUIRED,
                        0,
                        None,
                    ))
                    .await?;
                }
                Outcome::WrongPassword(did) => {
                    w.send(&join_info(
                        &did,
                        req.request_index,
                        RESULT_WRONG_PASSWORD,
                        0,
                        None,
                    ))
                    .await?;
                }
                Outcome::Full(did) => {
                    w.send(&join_info(&did, req.request_index, RESULT_FAILED, 0, None))
                        .await?;
                }
            }
        }
        // Leave a room.
        CMD_LEAVE => {
            let Some(did) = req.did else { return Ok(()) };
            let room = {
                let mut rooms = s.rooms.lock().await;
                let Some(mut room) = rooms.get(&did).cloned() else {
                    return Ok(());
                };
                if !room.is_member(my_uid) {
                    return Ok(());
                }
                room.members.retain(|m| m.userid != my_uid);
                if room.members.is_empty() {
                    let _ = rooms.remove(&did);
                } else if let Err(e) = rooms.insert(room.clone()) {
                    tracing::warn!(%e, "could not persist Xfire room");
                }
                room
            };
            broadcast_to_room(s, &room, my_uid, user_left(&did, my_uid)).await;
        }
        // Send a message to the room.
        CMD_SEND => {
            let Some(did) = req.did else { return Ok(()) };
            let Some(text) = req.message.clone() else { return Ok(()) };
            let text = clamp_message(text.trim());
            if text.is_empty() {
                return Ok(());
            }
            let room = {
                let rooms = s.rooms.lock().await;
                rooms.get(&did).cloned()
            };
            let Some(room) = room else { return Ok(()) };
            if !room.is_member(my_uid) {
                return Ok(());
            }
            if room.silenced {
                return Ok(());
            }
            // The sender's own client shows the message as it is typed, so
            // the room copy goes to the other members only.
            deliver_room_message(s, &room, &did, &me, my_uid, &text).await;
        }
        // Change the room topic.
        CMD_TOPIC => {
            let Some(did) = req.did else { return Ok(()) };
            let Some(topic) = req.name.clone() else { return Ok(()) };
            let topic = clamp_name(topic.trim());
            let Some(room) = update_room(s, &did, |room| {
                if !can_moderate(room, my_uid) {
                    return false;
                }
                room.name = topic.clone();
                true
            })
            .await
            else {
                return Ok(());
            };
            broadcast_to_room(s, &room, -1, topic_changed(&did, &topic)).await;
        }
        // Change the message of the day.
        CMD_MOTD => {
            let Some(did) = req.did else { return Ok(()) };
            let Some(text) = req.message.clone() else { return Ok(()) };
            let text = clamp_motd(text.trim());
            let Some(room) = update_room(s, &did, |room| {
                if !can_admin(room, my_uid) {
                    return false;
                }
                room.motd = text.clone();
                true
            })
            .await
            else {
                return Ok(());
            };
            broadcast_to_room(s, &room, -1, motd(&did, &text)).await;
        }
        // Change a member's permission.
        CMD_MEMBER_PERMISSION => {
            let Some(did) = req.did else { return Ok(()) };
            let Some(permission) = req.permission else {
                return Ok(());
            };
            let targets = req.userids.clone();
            let changed = {
                let mut rooms = s.rooms.lock().await;
                let Some(mut room) = rooms.get(&did).cloned() else {
                    return Ok(());
                };
                if !can_moderate(&room, my_uid) {
                    return Ok(());
                }
                let mut changed = Vec::new();
                for target in targets {
                    if let Some(member) = room.members.iter_mut().find(|m| m.userid == target) {
                        member.permission = permission;
                        changed.push(target);
                    }
                }
                if !changed.is_empty() {
                    if let Err(e) = rooms.insert(room.clone()) {
                        tracing::warn!(%e, "could not persist Xfire room");
                    }
                }
                changed
            };
            let room = room_snapshot(s, &did).await;
            if let Some(room) = room {
                for target in changed {
                    broadcast_to_room(
                        s,
                        &room,
                        -1,
                        member_permission(&did, target, permission),
                    )
                    .await;
                }
            }
        }
        // Ask for the room information and the member list.
        CMD_ROOM_INFO => {
            let mut wanted = req.dids.clone();
            if wanted.is_empty() {
                return Ok(());
            }
            let rooms = s.rooms.lock().await;
            // The client asked for several rooms at once and expects one
            // summary packet with parallel lists.
            let found: Vec<&Room> = wanted
                .drain(..)
                .filter_map(|did| rooms.get(&did))
                .collect();
            if !found.is_empty() {
                w.send(&persistent_infos(&found)).await?;
            }
            // And then the details of each room, including the members.
            for room in found {
                let Some(did) = xfire_rooms::parse_id(&room.did) else {
                    continue;
                };
                w.send(&room_info(room, &did)).await?;
            }
        }
        // Remove a member from the room.
        CMD_KICK => {
            let Some(did) = req.did else { return Ok(()) };
            let targets = req.userids.clone();
            let (room, removed) = {
                let mut rooms = s.rooms.lock().await;
                let Some(mut room) = rooms.get(&did).cloned() else {
                    return Ok(());
                };
                if !can_moderate(&room, my_uid) {
                    return Ok(());
                }
                let mut removed = Vec::new();
                for target in targets {
                    if target == 0 {
                        continue;
                    }
                    if room.members.iter().any(|m| m.userid == target) {
                        room.members.retain(|m| m.userid != target);
                        removed.push(target);
                    }
                }
                if !removed.is_empty() {
                    if room.members.is_empty() {
                        let _ = rooms.remove(&did);
                    } else if let Err(e) = rooms.insert(room.clone()) {
                        tracing::warn!(%e, "could not persist Xfire room");
                    }
                }
                (room, removed)
            };
            for target in removed {
                // The member that was removed hears about it, then the rest.
                if let Some(email) = s.store.lock().await.email_for_id(target) {
                    s.send_to(&email, member_kicked(&did, target)).await;
                }
                broadcast_to_room(s, &room, target, user_left(&did, target)).await;
            }
        }
        // Invite somebody to the room.
        CMD_INVITE => {
            let Some(did) = req.did else { return Ok(()) };
            let Some(room) = room_snapshot(s, &did).await else {
                return Ok(());
            };
            if !room.is_member(my_uid) {
                return Ok(());
            }
            let inviter = RoomMember {
                userid: my_uid,
                name: my_name.clone(),
                nick: my_nick.clone(),
                permission: room.permission_of(my_uid),
            };
            for target in req.userids.clone() {
                let Some(email) = s.store.lock().await.email_for_id(target) else {
                    continue;
                };
                let notice = invitation(&did, &room.name, &inviter);
                if s.send_to(&email, notice.clone()).await {
                    // The invitee is on the Xfire wire and joins the room
                    // with a create/join request of its own.
                    continue;
                }
                // The invitee is not on the Xfire wire. Tell them over the
                // protocol they do use and make them a member of the room,
                // so the room reaches them as well.
                let text = format!(
                    "{} invited you to the Xfire room \"{}\".",
                    my_name, room.name
                );
                s.state
                    .messenger
                    .xfire_send(&me, &email, &text, &s.state.mail_store)
                    .await;
                let member_name = s.display_name_of(&email).await;
                let member_nick = s.nick_of(&email).await.unwrap_or_else(|| member_name.clone());
                add_room_member(
                    s,
                    &did,
                    target,
                    &member_name,
                    &member_nick,
                    xfire_rooms::PERM_NORMAL,
                )
                .await;
            }
        }
        // Decline an invitation.
        CMD_REJECT => {
            let Some(did) = req.did else { return Ok(()) };
            let mut rooms = s.rooms.lock().await;
            if let Some(room) = rooms.get_mut(&did) {
                room.members.retain(|m| m.userid != my_uid);
                let _ = rooms.save();
            }
        }
        // Save the room so it is listed for next time.
        CMD_SAVE => {
            let Some(did) = req.did else { return Ok(()) };
            let room = room_snapshot(s, &did).await;
            let Some(room) = room else { return Ok(()) };
            if !room.is_member(my_uid) {
                return Ok(());
            }
            // The client sends the flag in 0x2A: set to save the room,
            // clear to drop it from the list.
            let save = req.save.unwrap_or(true);
            let mut rooms = s.rooms.lock().await;
            if let Err(e) = rooms.set_saved(my_uid, &did, save) {
                tracing::warn!(%e, "could not persist Xfire saved room");
            }
        }
        // Change the default permission new members get.
        CMD_DEFAULT_PERMISSION => {
            let Some(did) = req.did else { return Ok(()) };
            let Some(permission) = req.permission else {
                return Ok(());
            };
            let Some(room) = update_room(s, &did, |room| {
                if !can_admin(room, my_uid) {
                    return false;
                }
                room.default_permission = permission;
                true
            })
            .await
            else {
                return Ok(());
            };
            broadcast_to_room(s, &room, -1, default_permission(&did, permission)).await;
        }
        // Change the room password.
        CMD_PASSWORD => {
            let Some(did) = req.did else { return Ok(()) };
            let Some(password) = req.password.clone() else {
                return Ok(());
            };
            let secure = !password.is_empty();
            let Some(room) = update_room(s, &did, |room| {
                if !can_admin(room, my_uid) {
                    return false;
                }
                room.set_password(&password);
                true
            })
            .await
            else {
                return Ok(());
            };
            broadcast_to_room(s, &room, -1, password_changed(&did, secure)).await;
        }
        // Change who may find the room.
        CMD_ACCESS => {
            let Some(did) = req.did else { return Ok(()) };
            let Some(access) = req.access else { return Ok(()) };
            let Some(room) = update_room(s, &did, |room| {
                if !can_admin(room, my_uid) {
                    return false;
                }
                room.access = access;
                true
            })
            .await
            else {
                return Ok(());
            };
            broadcast_to_room(s, &room, -1, access_changed(&did, access)).await;
        }
        // Silence or unsilence the room.
        CMD_SILENCED => {
            let Some(did) = req.did else { return Ok(()) };
            let Some(silenced) = req.silenced else { return Ok(()) };
            let Some(room) = update_room(s, &did, |room| {
                if !can_admin(room, my_uid) {
                    return false;
                }
                room.silenced = silenced;
                true
            })
            .await
            else {
                return Ok(());
            };
            broadcast_to_room(s, &room, -1, silenced_changed(&did, silenced)).await;
        }
        // Switch the join and leave notices on or off.
        CMD_SHOW_JOIN_LEAVE => {
            let Some(did) = req.did else { return Ok(()) };
            let Some(show) = req.show_join_leave else { return Ok(()) };
            let Some(room) = update_room(s, &did, |room| {
                if !can_admin(room, my_uid) {
                    return false;
                }
                room.show_join_leave = show;
                true
            })
            .await
            else {
                return Ok(());
            };
            broadcast_to_room(s, &room, -1, show_join_leave_changed(&did, show)).await;
        }
        other => {
            tracing::debug!(command = other, "unhandled Xfire room command");
        }
    }
    Ok(())
}

/// The permission a member gets when joining a room.
fn join_permission(room: &xfire_rooms::Room, userid: i32) -> i32 {
    if room.owner == userid {
        return xfire_rooms::PERM_ADMIN;
    }
    room.default_permission
}

/// Whether a member may change the room's settings.
fn can_moderate(room: &xfire_rooms::Room, userid: i32) -> bool {
    room.permission_of(userid) >= xfire_rooms::PERM_MODERATOR
}
fn can_admin(room: &xfire_rooms::Room, userid: i32) -> bool {
    room.permission_of(userid) >= xfire_rooms::PERM_ADMIN
}

/// Apply a change to a room and persist it. Returns the updated room when
/// the change was applied.
async fn update_room<F>(s: &Server, did: &xfire_rooms::RoomId, change: F) -> Option<xfire_rooms::Room>
where
    F: FnOnce(&mut xfire_rooms::Room) -> bool,
{
    let mut rooms = s.rooms.lock().await;
    let mut room = rooms.get(did)?.clone();
    if !change(&mut room) {
        return None;
    }
    if let Err(e) = rooms.insert(room.clone()) {
        tracing::warn!(%e, "could not persist Xfire room");
        return None;
    }
    Some(room)
}

async fn room_snapshot(s: &Server, did: &xfire_rooms::RoomId) -> Option<xfire_rooms::Room> {
    let rooms = s.rooms.lock().await;
    rooms.get(did).cloned()
}

/// A reply that comes from a member of one of `my_uid`'s rooms belongs to
/// that room: deliver it to the room instead of turning it into a private
/// chat. Returns true when the reply was routed into a room.
async fn route_reply_to_room(
    s: &Server,
    my_uid: i32,
    from: &str,
    text: &str,
) -> bool {
    let Ok(from_uid) = s.uid(from).await else {
        return false;
    };
    let hit = {
        let rooms = s.rooms.lock().await;
        rooms
            .shared_room(my_uid, from_uid)
            .and_then(|room| room.id().map(|did| (did, room.clone())))
    };
    let Some((did, room)) = hit else {
        return false;
    };
    deliver_room_message(s, &room, &did, from, from_uid, text).await;
    true
}

async fn handle_message(
    s: &Server,
    w: &mut Writer,
    session: &mut Session,
    message: XMessage,
    outbound_tx: &mpsc::Sender<Outbound>,
    event_rx: &mut Option<mpsc::Receiver<XfireEvent>>,
) -> Result<()> {
    let kind = message.kind;
    // Everything except ClientVersion/LoginRequest requires authentication.
    if !matches!(kind, 3 | 1) && session.email.is_none() {
        return Ok(());
    }
    match kind {
        // Client version: issue the login challenge.
        3 => {
            let salt = xfire_auth::challenge()?;
            session.challenge = Some(salt.clone());
            w.send(&XMessage::new(128).attr(XAttr::text("salt", AttrValue::Str(salt))))
                .await?;
        }
        1 => {
            login_request(s, w, session, &message, outbound_tx, event_rx).await?;
        }
        // Init flurry, only once authenticated.
        17 => {
            if let Some(me) = session.email.clone() {
                send_flurry(s, w, &me, session.userid).await?;
            }
        }
        // The client sends chat as kind 2 (UDP semantics) and expects kind 133
        // back; the message layout is identical.
        2 | 133 => {
            handle_chat(s, w, session, &message).await?;
        }
        // Chat rooms: create, join, leave, invite, talk.
        25 => {
            handle_room_request(s, w, session, &message).await?;
        }
        // Keep-alive
        13 => {
            w.send(&XMessage::new(144).attr(XAttr::text("value", AttrValue::Int(0))))
                .await?;
        }
        // Client configuration: answer with the Did constant.
        16 => {
            w.send(&XMessage::new(400).attr(XAttr::text(
                "did",
                AttrValue::Did([
                    0xd1, 0xc2, 0x95, 0x33, 0x84, 0xc4, 0xcc, 0xb2, 0x31, 0x50, 0x1f, 0x0e, 0x43,
                    0xc5, 0x89, 0x30, 0xb2, 0xa7, 0x0e, 0x4a, 0xb6,
                ]),
            )))
            .await?;
        }
        // Friend search: allocated names, never addresses.
        12 => {
            if let Some(query) = message.attr_value("name").and_then(AttrValue::as_str) {
                let results = s.names.lock().await.search_names(query, 25);
                let unknown = vec!["Unknown".to_string(); results.len()];
                w.send(&XMessage::new(143)
                    .attr(XAttr::text("name", AttrValue::ListStr(results.clone())))
                    .attr(XAttr::text("fname", AttrValue::ListStr(unknown.clone())))
                    .attr(XAttr::text("lname", AttrValue::ListStr(unknown.clone())))
                    .attr(XAttr::text("email", AttrValue::ListStr(unknown))))
                .await?;
            }
        }
        // Friend invitation
        6 => {
            let Some(me) = session.email.clone() else { return Ok(()) };
            let name = message.attr_value("name").and_then(AttrValue::as_str).map(String::from);
            let invite_msg = message.attr_value("msg").and_then(AttrValue::as_str).map(String::from).unwrap_or_default();
            let Some(name) = name else { return Ok(()) };
            let Some(key) = xfire_auth::name_key(&name) else { return Ok(()) };
            let target = s.resolve_name(&key).await;
            let Some(target) = target else { return Ok(()) };
            // Chatbots and the echo bot cannot accept invitations themselves,
            // so adding one must behave like an accepted request: the contact
            // appears on the inviter's friend list right away, mirroring how
            // MSN/AIM chatbots become reachable contacts directly.
            if s.state.bots.get(&target).await.is_some() || target == "echo@hotmail.com" {
                s.add_contact(&me, &target).await;
                s.send_friends_refresh(&me).await;
                if let Ok(target_uid) = s.store.lock().await.user_id(&target) {
                    let target_sid = s.sid_for(&target).await;
                    s.send_to(&me, friends_session_assign(vec![target_uid], vec![target_sid])).await;
                }
                return Ok(());
            }
            s.store.lock().await.add_request(&me, &target, &invite_msg)?;
            let my_name = {
                let names = s.names.lock().await;
                Server::built_name(&names, &me)
            };
            let my_nick = s.nick_of(&me).await.unwrap_or_else(|| my_name.clone());
            s.send_to(
                &target,
                XMessage::new(138)
                    .attr(XAttr::text("name", AttrValue::ListStr(vec![my_name])))
                    .attr(XAttr::text("nick", AttrValue::ListStr(vec![my_nick])))
                    .attr(XAttr::text("msg", AttrValue::ListStr(vec![invite_msg]))),
            )
            .await;
        }
        // Friend request accepted
        7 => {
            let Some(me) = session.email.clone() else { return Ok(()) };
            let name = message.attr_value("name").and_then(AttrValue::as_str).map(String::from);
            let Some(name) = name else { return Ok(()) };
            let Some(key) = xfire_auth::name_key(&name) else { return Ok(()) };
            let requester = s.resolve_name(&key).await;
            let Some(requester) = requester else { return Ok(()) };
            s.store.lock().await.clear_request(&requester, &me)?;
            // Mutually add to both contact lists (bots are not accounts; ignore).
            s.add_contact(&me, &requester).await;
            s.add_contact(&requester, &me).await;
            s.send_friends_refresh(&me).await;
            s.send_friends_refresh(&requester).await;
            // Online-state push for both directions.
            let me_uid = session.userid;
            let my_sid = session.sid;
            if let Some(other_uid) = s.store.lock().await.user_id(&requester).ok() {
                let other_sid = s.sid_for(&requester).await;
                if s.sessions.lock().await.contains_key(&requester) {
                    s.send_to(&me, friends_session_assign(vec![other_uid], vec![other_sid])).await;
                    s.send_to(&requester, friends_session_assign(vec![me_uid], vec![my_sid])).await;
                }
            }
        }
        // Friend request declined
        8 => {
            let Some(me) = session.email.clone() else { return Ok(()) };
            let name = message.attr_value("name").and_then(AttrValue::as_str).map(String::from);
            if let Some(key) = name.as_deref().and_then(xfire_auth::name_key) {
                let requester = s.resolve_name(&key).await;
                if let Some(requester) = requester {
                    s.store.lock().await.clear_request(&requester, &me)?;
                }
            }
        }
        // Friend removed
        9 => {
            let Some(me) = session.email.clone() else { return Ok(()) };
            let Some(userid) = message.attr_value("userid").and_then(AttrValue::as_int) else { return Ok(()) };
            let target = s.store.lock().await.email_for_id(userid);
            if let Some(target) = target {
                s.remove_contact(&me, &target).await;
                w.send(&XMessage::new(139).attr(XAttr::text("userid", AttrValue::Int(userid))))
                    .await?;
                if s.sessions.lock().await.contains_key(&target) {
                    let my_uid = session.userid;
                    s.send_to(&target, XMessage::new(139).attr(XAttr::text("userid", AttrValue::Int(my_uid))))
                        .await;
                }
            }
        }
        // Preference update from the client: presence means "unchecked",
        // except key 6 (ChatShowTimestamps) where presence means "checked".
        10 => {
            let Some(me) = session.email.clone() else { return Ok(()) };
            if let Some(AttrValue::IntMap(entries)) = message.attr_value("prefs") {
                let present: std::collections::HashSet<i32> =
                    entries.iter().map(|(k, _)| *k).collect();
                let map: Vec<(i32, String)> = crate::xfire_store::PREF_KEYS
                    .iter()
                    .map(|key| {
                        let checked = if *key == 6 {
                            present.contains(&(*key as i32))
                        } else {
                            !present.contains(&(*key as i32))
                        };
                        (*key as i32, if checked { "1".to_string() } else { "0".to_string() })
                    })
                    .collect();
                s.store.lock().await.set_prefs(&me, map)?;
            }
        }
        // Nickname change
        14 => {
            let Some(me) = session.email.clone() else { return Ok(()) };
            if let Some(nick) = message.attr_value("nick").and_then(AttrValue::as_str) {
                let nick: String = nick.chars().take(35).collect();
                if s.store.lock().await.set_nick(&me, &nick).is_ok() {
                    // Buddies see the new name on their next refresh; push now.
                    // Each buddy gets their *own* list with my fresh nick.
                    for (contact, online) in s.friend_states(&me).await {
                        if online && contact != me {
                            s.send_friends_refresh(&contact).await;
                        }
                    }
                }
            }
        }
        // Status change: raw 0x2e string attribute
        32 => {
            let Some(me) = session.email.clone() else { return Ok(()) };
            if let Some(text) = message.attr_raw(0x2e).and_then(AttrValue::as_str) {
                let status: String = text.trim().chars().take(140).collect();
                let me_sid = session.sid;
                for (contact, online) in s.friend_states(&me).await {
                    if online && s.sessions.lock().await.contains_key(&contact) {
                        s.send_to(
                            &contact,
                            XMessage::new(154)
                                .attr(XAttr::text("sid", AttrValue::ListSid(vec![me_sid])))
                                .attr(XAttr::text("msg", AttrValue::ListStr(vec![status.clone()]))),
                        )
                        .await;
                    }
                }
            }
        }
        // Game information
        4 => {
            let Some(me) = session.email.clone() else { return Ok(()) };
            let game = (
                message.attr_value("gameid").and_then(AttrValue::as_int).unwrap_or(0),
                message.attr_value("gip").and_then(AttrValue::as_int).unwrap_or(0),
                message.attr_value("gport").and_then(AttrValue::as_int).unwrap_or(0),
            );
            let my_sid = session.sid;
            for (contact, online) in s.friend_states(&me).await {
                if online && s.sessions.lock().await.contains_key(&contact) {
                    s.send_to(
                        &contact,
                        XMessage::new(135)
                            .attr(XAttr::text("sid", AttrValue::ListSid(vec![my_sid])))
                            .attr(XAttr::text("gameid", AttrValue::ListInt(vec![game.0])))
                            .attr(XAttr::text("gip", AttrValue::ListInt(vec![game.1])))
                            .attr(XAttr::text("gport", AttrValue::ListInt(vec![game.2]))),
                    )
                    .await;
                }
            }
        }
        // Game server lists: empty responses; the client tolerates them.
        22 => {
            let gameid = message.attr_raw(0x21).and_then(AttrValue::as_int).unwrap_or(0);
            w.send(&XMessage::new(150)
                .attr(XAttr::raw(0x21, AttrValue::Int(gameid)))
                .attr(XAttr::raw(0x22, AttrValue::ListInt(vec![])))
                .attr(XAttr::raw(0x23, AttrValue::ListInt(vec![]))))
            .await?;
        }
        21 => {
            let gameid = message.attr_value("gameid").and_then(AttrValue::as_int).unwrap_or(0);
            w.send(&XMessage::new(149)
                .attr(XAttr::text("gameid", AttrValue::Int(gameid)))
                .attr(XAttr::text("gip", AttrValue::ListInt(vec![])))
                .attr(XAttr::text("gport", AttrValue::ListInt(vec![])))
                .attr(XAttr::text("friends", AttrValue::ListListInt(vec![]))))
            .await?;
        }
        // Group create: raw 0x1a string attribute
        26 => {
            let Some(me) = session.email.clone() else { return Ok(()) };
            if let Some(name) = message.attr_raw(0x1a).and_then(AttrValue::as_str) {
                match s.state.mail_store.messenger_group_update(&me, "add", "", name).await {
                    Ok(id) => {
                        if let Ok(id) = id.parse::<i32>() {
                            w.send(&XMessage::new(153)
                                .attr(XAttr::raw(0x19, AttrValue::Int(id)))
                                .attr(XAttr::raw(0x1a, AttrValue::Str(name.chars().take(61).collect()))))
                            .await?;
                        }
                    }
                    Err(code) => tracing::debug!(code, "Xfire group create rejected"),
                }
            }
        }
        // Group remove: raw 0x19 int attribute; group 0 is unremovable
        27 => {
            let Some(me) = session.email.clone() else { return Ok(()) };
            if let Some(id) = message.attr_raw(0x19).and_then(AttrValue::as_int) {
                if id != 0 {
                    let _ = s.state.mail_store.messenger_group_update(&me, "remove", &id.to_string(), "").await;
                }
            }
        }
        // Group rename: raw 0x19 int and raw 0x1a string
        28 => {
            let Some(me) = session.email.clone() else { return Ok(()) };
            let id = message.attr_raw(0x19).and_then(AttrValue::as_int);
            let name = message.attr_raw(0x1a).and_then(AttrValue::as_str).map(String::from);
            if let (Some(id), Some(name)) = (id, name) {
                if id != 0 {
                    let _ = s.state.mail_store.messenger_group_update(&me, "rename", &id.to_string(), &name).await;
                }
            }
        }
        // Logout: tell the session loop to end cleanly so cleanup runs.
        36 => {
            tracing::info!("Xfire client logged out; closing session");
            session.closing = true;
        }
        // Unknown / unsupported: log and ignore.
        other => {
            tracing::debug!(kind = other, "unhandled Xfire message");
        }
    }
    Ok(())
}

async fn presence_tick(s: &Server, w: &mut Writer, session: &mut Session) -> Result<()> {
    let Some(me) = session.email.clone() else {
        return Ok(());
    };
    let mut changed = Vec::new();
    for (contact, online) in s.friend_states(&me).await {
        let previous = session.seen.get(&contact).copied();
        if previous != Some(online) {
            session.seen.insert(contact.clone(), online);
            // First tick seeds the baseline silently; transitions after that
            // are pushed.
            if previous.is_some() {
                changed.push((contact, online));
            }
        }
    }
    for (contact, online) in changed {
        let Ok(uid) = s.uid(&contact).await else { continue };
        let sid = if online { s.sid_for(&contact).await } else { [0; 16] };
        w.send(&friends_session_assign(vec![uid], vec![sid])).await?;
    }
    Ok(())
}

async fn connection(s: Arc<Server>, mut stream: TcpStream, ppp: bool) -> Result<()> {
    let peer = stream.peer_addr()?;
    tracing::info!(%peer, ppp, "Xfire client connected");
    // The client opens with the four bytes UA01 before any framed message.
    let mut opening = [0; 4];
    stream.read_exact(&mut opening).await?;
    if &opening != b"UA01" {
        bail!("missing UA01 greeting");
    }
    let remote_ip = ip_to_int(peer.ip());
    let (r, w) = stream.into_split();
    let (tx, mut rx) = mpsc::channel(32);
    let task = tokio::spawn(reader(r, tx));
    let mut w = Writer { stream: w };
    let mut session = Session::new(remote_ip);
    let (outbound_tx, mut outbound_rx) = mpsc::channel::<Outbound>(100);
    let mut event_rx: Option<mpsc::Receiver<XfireEvent>> = None;
    let mut tick = tokio::time::interval(Duration::from_secs(2));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let outcome: Result<()> = async {
        loop {
            tokio::select! {
                frame = rx.recv() => {
                    let Some(message) = frame else { break };
                    if let Err(e) = handle_message(&s, &mut w, &mut session, message, &outbound_tx, &mut event_rx).await {
                        // Never let a non-transport failure kill the session:
                        // the client would experience it as a dropped
                        // connection. Log and keep the session alive.
                        tracing::warn!(%e, "Xfire message handler failed; session kept open");
                    }
                    if session.closing { break; }
                }
                outbound = outbound_rx.recv() => {
                    match outbound {
                        Some(Outbound::Message(message)) => {
                            if let Err(e) = w.send(&message).await {
                                tracing::warn!(%e, "Xfire write failed; ending session");
                                break;
                            }
                        }
                        Some(Outbound::Close) | None => break,
                    }
                }
                event = async {
                    match &mut event_rx {
                        Some(rx) => rx.recv().await,
                        None => std::future::pending::<Option<XfireEvent>>().await,
                    }
                } => {
                    match event {
                        Some(XfireEvent::Message { from, text, .. }) => {
                            if session.email.is_some() {
                                // A reply from a member of one of this
                                // user's rooms belongs to that room, not to
                                // a private conversation.
                                let routed = route_reply_to_room(&s, session.userid, &from, &text).await;
                                if !routed {
                                    let sid = s.sid_for(&from).await;
                                    let idx = session.next_imindex();
                                    if let Err(e) = w.send(&chat_content(sid, idx, &text)).await {
                                        tracing::warn!(%e, "Xfire write failed; ending session");
                                        break;
                                    }
                                }
                            }
                        }
                        None => break,
                    }
                }
                _ = tick.tick(), if session.email.is_some() => {
                    if let Err(e) = presence_tick(&s, &mut w, &mut session).await {
                        tracing::warn!(%e, "Xfire presence tick failed; session kept open");
                    }
                }
            }
        }
        Ok(())
    }
    .await;
    task.abort();

    session.active.store(false, Ordering::Release);
    if let Some(email) = session.email.clone() {
        let removed = {
            let mut sessions = s.sessions.lock().await;
            match sessions.get(&email) {
                Some(entry) if entry.generation == session.generation => {
                    sessions.remove(&email);
                    true
                }
                _ => false,
            }
        };
        if removed {
            s.state
                .messenger
                .xfire_disconnect(&email, session.conn_generation, &s.state.mail_store)
                .await;
            s.notify_friends_presence(&email, session.userid, session.sid, false)
                .await;
        }
        if !session.bot_session.is_empty() {
            s.state.bots.reset_messenger_session(&session.bot_session).await;
        }
    }
    outcome
}

pub(crate) async fn serve(state: Arc<AppState>, bind: String) -> Result<()> {
    let addr: SocketAddr = bind.parse().context("invalid RETROWEB_XFIRE_LISTEN")?;
    let s = Server::new(state)?;
    s.refresh().await?;
    let listener = TcpListener::bind(addr).await?;
    // Internal PPP socket is separate from the direct listener, exactly like
    // the AIM service; the NAT forwards guest port 25999 traffic here.
    let ppp_listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 15191))
        .await
        .context("Xfire internal PPP port 15191 unavailable")?;
    tracing::info!(%addr, "native Xfire TCP listener ready");
    loop {
        let ((stream, peer), ppp) = tokio::select! {
            result=listener.accept() => (result?,false),
            result=ppp_listener.accept() => (result?,true),
        };
        let s = s.clone();
        tokio::spawn(async move {
            if let Err(error) = connection(s, stream, ppp).await {
                tracing::debug!(%peer, %error, "Xfire connection ended");
            }
        });
    }
}

#[cfg(test)]
mod group_fanout_tests {
    use super::dedup_sids;

    #[test]
    fn repeated_session_ids_are_dropped() {
        let a = [1u8; 16];
        let b = [2u8; 16];
        let c = [3u8; 16];
        assert_eq!(dedup_sids(vec![a, b, a, c, b]), vec![a, b, c]);
    }

    #[test]
    fn distinct_session_ids_keep_their_order() {
        let a = [7u8; 16];
        let b = [8u8; 16];
        assert_eq!(dedup_sids(vec![b, a]), vec![b, a]);
        assert_eq!(dedup_sids(vec![a]), vec![a]);
        assert!(dedup_sids(vec![]).is_empty());
    }
}
