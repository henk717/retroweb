//! MSN Messenger compatibility service, initially targeting Windows Messenger 4.7/MSNP8.
//!
//! The implementation follows the Escargot server's documented MSNP behavior and
//! is a non-commercial compatibility port. See THIRD-PARTY-NOTICES.md.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use percent_encoding::{percent_decode_str, utf8_percent_encode, CONTROLS};
use sha2::Digest;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio::sync::{Mutex, mpsc};

use crate::http_wire::{parse_query_params, HttpResponse, ParsedRequest};
use crate::mail_server::{MailProvider, MailStore};

const GATEWAY_HOSTS: &[&str] = &["gateway.messenger.hotmail.com", "messenger.hotmail.com"];
const GATEWAY_PATH: &str = "/gateway/gateway.dll";
const SESSION_TTL: Duration = Duration::from_secs(30 * 60);
const TOKEN_TTL: Duration = Duration::from_secs(2 * 60);
const UPDATE_DOWNLOAD: &str = "http://messenger.hotmail.com/retroweb-messenger-update/setup.exe";
const UPDATE_INFO: &str = "http://messenger.hotmail.com/retroweb-messenger-update/";
const UPDATE_MAX: u64 = 64 * 1024 * 1024;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

struct GatewaySession {
    id: String,
    server: String,
    dialect: u8,
    gateway_ip: String,
    email: Option<String>,
    nickname: Option<String>,
    authenticated: bool,
    room_id: Option<String>,
    bot_active: bool,
    bot_email: Option<String>,
    active: Arc<AtomicBool>,
    closed: bool,
    serial: u32,
    last_seen: Instant,
}

struct SwitchboardTicket {
    email: String,
    nickname: String,
    room_id: Option<String>,
    expires: Instant,
}

#[derive(Clone)]
struct ChatMember {
    gateway_id: String,
    email: String,
    nickname: String,
}

#[derive(Clone)]
struct PresenceState {
    status: String,
    nickname: String,
    capabilities: String,
    msn_object: Option<String>,
    dialect: u8,
}

fn presence_wire(kind: &str, trid: Option<&str>, email: &str, state: &PresenceState, dialect: u8) -> String {
    let prefix = match trid { Some(trid) => format!("{kind} {trid}"), None => kind.to_string() };
    let mut value = format!("{prefix} {} {} {} {}", state.status, email, encode_msnp_name(&state.nickname), state.capabilities);
    if dialect >= 9 {
        value.push(' ');
        // Client MSNObject fields are already percent encoded as MSNP tokens.
        value.push_str(state.msn_object.as_deref().unwrap_or("%3Cmsnobj%2F%3E"));
    }
    value.push_str("\r\n");
    value
}

/// Events delivered to an authenticated OSCAR session.
#[derive(Debug, Clone)]
pub(crate) enum AimEvent { Message { from: String, text: String, msn_initiated: bool } }
struct AimPeer { generation: u64, tx: mpsc::Sender<AimEvent> }
struct AimPending { target:String, expires:Instant, frames:Vec<Vec<u8>> }
/// Events delivered to an authenticated Xfire session.
#[derive(Debug, Clone)]
pub(crate) enum XfireEvent { Message { from: String, text: String,} }
struct XfirePeer { generation: u64, tx: mpsc::Sender<XfireEvent> }
struct XfirePending { target:String, expires:Instant, frames:Vec<Vec<u8>> }
fn aim_address_matches(a:&str,b:&str)->bool {
    if a.eq_ignore_ascii_case(b){return true}
    let a=a.to_ascii_lowercase();let b=b.to_ascii_lowercase();
    match (a.split_once('@'),b.split_once('@')) { (Some((u,"aol.com")),Some((v,"aim.com")))|(Some((u,"aim.com")),Some((v,"aol.com")))=>u==v,_=>false }
}

struct LoginToken {
    email: String,
    nickname: String,
    expires: Instant,
}

/// State for Passport's legacy TWN login and the Messenger HTTP gateway.
pub struct MessengerService {
    sessions: Mutex<HashMap<String, GatewaySession>>,
    login_tokens: Mutex<HashMap<String, LoginToken>>,
    nicknames: Mutex<HashMap<String, String>>,
    switchboard_tickets: Mutex<HashMap<String, SwitchboardTicket>>,
    rooms: Mutex<HashMap<String, Vec<ChatMember>>>,
    pending_switchboard: Arc<Mutex<HashMap<String, Vec<Vec<u8>>>>>,
    bots: Option<Arc<crate::bots::BotService>>,
    presence: Mutex<HashMap<String, PresenceState>>,
    pending_presence: Mutex<HashMap<String, Vec<String>>>,
    aim_peers: Mutex<HashMap<String, AimPeer>>,
    aim_pending_rooms: Mutex<HashMap<String, AimPending>>,
    xfire_peers: Mutex<HashMap<String, XfirePeer>>,
    xfire_pending_rooms: Mutex<HashMap<String, XfirePending>>,
    avatar_fragments: Mutex<HashMap<String, crate::msn_avatar::Assembly>>,
    update_dir: Option<PathBuf>,
    update_cache: Mutex<Option<(u64, Option<SystemTime>, Instant, Option<String>)>>,
}

impl MessengerService {
    pub fn new() -> Self {
        Self::create(None, None)
    }

    pub fn with_bots(bots: Arc<crate::bots::BotService>, data_dir: &Path) -> Self {
        Self::create(Some(bots), Some(data_dir.join("messenger-updates")))
    }

    fn create(bots: Option<Arc<crate::bots::BotService>>, update_dir: Option<PathBuf>) -> Self {
        Self {
            bots,
            update_dir,
            update_cache: Mutex::new(None),
            sessions: Mutex::new(HashMap::new()),
            login_tokens: Mutex::new(HashMap::new()),
            nicknames: Mutex::new(HashMap::new()),
            switchboard_tickets: Mutex::new(HashMap::new()),
            rooms: Mutex::new(HashMap::new()),
            pending_switchboard: Arc::new(Mutex::new(HashMap::new())),
            presence: Mutex::new(HashMap::new()),
            pending_presence: Mutex::new(HashMap::new()),
            aim_peers: Mutex::new(HashMap::new()),
            aim_pending_rooms: Mutex::new(HashMap::new()),
            xfire_peers: Mutex::new(HashMap::new()),
            xfire_pending_rooms: Mutex::new(HashMap::new()),
            avatar_fragments: Mutex::new(HashMap::new()),
        }
    }

    /// Register an authenticated AIM endpoint. A generation guards against an
    /// older connection removing its replacement during disconnect.
    pub(crate) async fn aim_connect(&self, email: &str, store: &MailStore) -> (u64, mpsc::Receiver<AimEvent>) {
        let email=email.to_ascii_lowercase();
        let generation=NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let (tx, rx)=mpsc::channel(100);
        self.aim_peers.lock().await.insert(email.clone(), AimPeer { generation, tx });
        let peers=self.presence.lock().await.iter().map(|(e,p)|(e.clone(),p.clone())).collect::<Vec<_>>();
        for (peer,state) in peers {
            if peer!=email {
                for contact in store.messenger_contacts(&peer).await.iter().filter(|c|aim_address_matches(c,&email)) {
                    // Standalone Xfire identities display as the account name,
                    // not as the synthetic .local address.
                    let display=contact.strip_suffix("@xfire.local").unwrap_or(contact).to_string();
                    let p=PresenceState{status:"NLN".into(),nickname:display,capabilities:"0".into(),msn_object:None,dialect:state.dialect};
                    self.pending_presence.lock().await.entry(peer.clone()).or_default().push(presence_wire("NLN",None,contact,&p,state.dialect));
                }
            }
        }
        (generation,rx)
    }
    pub(crate) async fn aim_disconnect(&self, email:&str, generation:u64, store:&MailStore) {
        let email=email.to_ascii_lowercase();
        let removed={let mut peers=self.aim_peers.lock().await;if peers.get(&email).is_some_and(|p|p.generation==generation){peers.remove(&email);true}else{false}};
        if !removed {return}
        let mut notify=Vec::new();let mut removed_rooms=Vec::new();
        {let mut rooms=self.rooms.lock().await;for (room,members) in rooms.iter_mut(){
            let display=members.iter().find(|m|m.gateway_id==format!("aim:{email}")).map(|m|m.email.clone());
            members.retain(|m|m.gateway_id!=format!("aim:{email}"));
            if let Some(display)=display {notify.extend(members.iter().filter(|m|!m.gateway_id.starts_with("aim:")).map(|m|(m.gateway_id.clone(),display.clone())));}
            if members.is_empty(){removed_rooms.push(room.clone());}
        }for room in &removed_rooms{rooms.remove(room);}}
        {let mut pending=self.aim_pending_rooms.lock().await;for room in removed_rooms{pending.remove(&room);}}
        for (id,display) in notify {self.queue_switchboard(&id,format!("BYE {display}\r\n").into_bytes()).await;}
        if !self.presence.lock().await.contains_key(&email) && !self.xfire_peers.lock().await.contains_key(&email) {
            let peers=self.presence.lock().await.keys().cloned().collect::<Vec<_>>();
            for peer in peers {for contact in store.messenger_contacts(&peer).await.iter().filter(|c|aim_address_matches(c,&email)){self.pending_presence.lock().await.entry(peer.clone()).or_default().push(format!("FLN {contact}\r\n"));}}
        }
    }
    async fn aim_peer_key(&self,email:&str)->Option<String> {
        let email=email.to_ascii_lowercase();let peers=self.aim_peers.lock().await;
        if peers.contains_key(&email) {return Some(email)}
        if let Some((local,"aim.com"))=email.split_once('@') {let alt=format!("{local}@aol.com");if peers.contains_key(&alt){return Some(alt)}}
        if let Some((local,"aol.com"))=email.split_once('@') {let alt=format!("{local}@aim.com");if peers.contains_key(&alt){return Some(alt)}}
        None
    }
    pub(crate) async fn aim_is_online(&self,email:&str)->bool {
        self.aim_peers.lock().await.contains_key(&email.to_ascii_lowercase()) || self.xfire_peers.lock().await.contains_key(&email.to_ascii_lowercase()) || self.presence.lock().await.contains_key(&email.to_ascii_lowercase())
    }
    /// Deliver AIM-originated text to a live AIM peer or MSN switchboard.
    /// MSN clients must first accept an RNG; messages are held until ANS.
    pub(crate) async fn aim_send(&self, from:&str, to:&str, text:&str, store:&MailStore)->bool {
        let (from,to)=(from.to_ascii_lowercase(),to.to_ascii_lowercase());
        if from==to || text.is_empty() || text.len()>1450 {return false}
        if let Some(tx)=self.aim_peers.lock().await.get(&to).map(|p|p.tx.clone()) {
            return tx.try_send(AimEvent::Message{from,text:text.to_owned(),msn_initiated:false}).is_ok();
        }
        if let Some(tx)=self.xfire_peers.lock().await.get(&to).map(|p|p.tx.clone()) {
            return tx.try_send(XfireEvent::Message{from,text:text.to_owned(),}).is_ok();
        }
        let target={self.presence.lock().await.get(&to).cloned()};
        let Some(target)=target else{return false};
        let aim_id=format!("aim:{from}");
        let display_from=if let Some((local,"aol.com"))=from.split_once('@') {let alt=format!("{local}@aim.com");if store.messenger_contacts(&to).await.contains(&alt){alt}else{from.clone()}}else{from.clone()};
        let payload=format!("MIME-Version: 1.0\r\nContent-Type: text/plain; charset=UTF-8\r\n\r\n{text}");
        let frame=format!("MSG {display_from} {} {}\r\n{payload}",encode_msnp_name(&display_from),payload.len()).into_bytes();
        let mut rooms=self.rooms.lock().await;
        let existing=rooms.iter().find(|(_,m)|m.iter().any(|x|x.gateway_id==aim_id) && m.iter().any(|x|x.email==to)).map(|(_,m)|m.iter().filter(|x|x.email==to).map(|x|x.gateway_id.clone()).collect::<Vec<_>>());
        if let Some(ids)=existing {drop(rooms);for id in ids {self.queue_switchboard(&id,frame.clone()).await;}return true}
        // Pending invitations are keyed by room and target. Bound queue sizes
        // and remove expired invitations before generating a new one.
        let mut pending=self.aim_pending_rooms.lock().await;
        let expired=pending.iter().filter(|(_,p)|p.expires<=Instant::now()).map(|(k,_)|k.clone()).collect::<Vec<_>>();
        for key in expired {pending.remove(&key);rooms.remove(&key);}
        if let Some((_,p))=pending.iter_mut().find(|(room,p)|p.target==to && rooms.get(*room).is_some_and(|m|m.iter().any(|m|m.gateway_id==aim_id))) {
            if p.frames.len()>=20 {return false} p.frames.push(frame);return true;
        }
        let room=self.new_room_id();let ticket=self.new_id(&to);
        rooms.insert(room.clone(),vec![ChatMember{gateway_id:aim_id,email:display_from.clone(),nickname:display_from.clone()}]);
        pending.insert(room.clone(),AimPending{target:to.clone(),expires:Instant::now()+TOKEN_TTL,frames:vec![frame]});drop(pending);drop(rooms);
        self.switchboard_tickets.lock().await.insert(ticket.clone(),SwitchboardTicket{email:to.clone(),nickname:target.nickname,room_id:Some(room.clone()),expires:Instant::now()+TOKEN_TTL});
        self.pending_presence.lock().await.entry(to).or_default().push(format!("RNG {room} messenger.hotmail.com:1863 CKI {ticket} {display_from} {}\r\n",encode_msnp_name(&display_from)));
        true
    }

    /// Register an authenticated Xfire endpoint. Mirrors aim_connect.
    pub(crate) async fn xfire_connect(&self, email: &str, store: &MailStore) -> (u64, mpsc::Receiver<XfireEvent>) {
        let email=email.to_ascii_lowercase();
        let generation=NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let (tx, rx)=mpsc::channel(100);
        self.xfire_peers.lock().await.insert(email.clone(), XfirePeer { generation, tx });
        let peers=self.presence.lock().await.iter().map(|(e,p)|(e.clone(),p.clone())).collect::<Vec<_>>();
        for (peer,state) in peers {
            if peer!=email {
                for contact in store.messenger_contacts(&peer).await.iter().filter(|c|aim_address_matches(c,&email)) {
                    let p=PresenceState{status:"NLN".into(),nickname:contact.clone(),capabilities:"0".into(),msn_object:None,dialect:state.dialect};
                    self.pending_presence.lock().await.entry(peer.clone()).or_default().push(presence_wire("NLN",None,contact,&p,state.dialect));
                }
            }
        }
        (generation,rx)
    }
    pub(crate) async fn xfire_disconnect(&self, email:&str, generation:u64, store:&MailStore) {
        let email=email.to_ascii_lowercase();
        let removed={let mut peers=self.xfire_peers.lock().await;if peers.get(&email).is_some_and(|p|p.generation==generation){peers.remove(&email);true}else{false}};
        if !removed {return}
        let mut notify=Vec::new();let mut removed_rooms=Vec::new();
        {let mut rooms=self.rooms.lock().await;for (room,members) in rooms.iter_mut(){
            let display=members.iter().find(|m|m.gateway_id==format!("xfire:{email}")).map(|m|m.email.clone());
            members.retain(|m|m.gateway_id!=format!("xfire:{email}"));
            if let Some(display)=display {notify.extend(members.iter().filter(|m|!m.gateway_id.starts_with("xfire:")).map(|m|(m.gateway_id.clone(),display.clone())));}
            if members.is_empty(){removed_rooms.push(room.clone());}
        }for room in &removed_rooms{rooms.remove(room);}}
        {let mut pending=self.xfire_pending_rooms.lock().await;for room in removed_rooms{pending.remove(&room);}}
        for (id,display) in notify {self.queue_switchboard(&id,format!("BYE {display}\r\n").into_bytes()).await;}
        if !self.presence.lock().await.contains_key(&email) && !self.aim_peers.lock().await.contains_key(&email) {
            let peers=self.presence.lock().await.keys().cloned().collect::<Vec<_>>();
            for peer in peers {for contact in store.messenger_contacts(&peer).await.iter().filter(|c|aim_address_matches(c,&email)){self.pending_presence.lock().await.entry(peer.clone()).or_default().push(format!("FLN {contact}\r\n"));}}
        }
    }
    /// Deliver Xfire-originated text to a live Xfire/AIM peer or an MSN switchboard.
    /// Mirrors aim_send.
    pub(crate) async fn xfire_send(&self, from:&str, to:&str, text:&str, store:&MailStore)->bool {
        let (from,to)=(from.to_ascii_lowercase(),to.to_ascii_lowercase());
        if from==to || text.is_empty() || text.len()>1450 {return false}
        if let Some(tx)=self.xfire_peers.lock().await.get(&to).map(|p|p.tx.clone()) {
            return tx.try_send(XfireEvent::Message{from,text:text.to_owned(),}).is_ok();
        }
        if let Some(tx)=self.aim_peers.lock().await.get(&to).map(|p|p.tx.clone()) {
            return tx.try_send(AimEvent::Message{from,text:text.to_owned(),msn_initiated:false}).is_ok();
        }
        let target={self.presence.lock().await.get(&to).cloned()};
        let Some(target)=target else{return false};
        let xfire_id=format!("xfire:{from}");
        let display_from=if let Some((local,"aol.com"))=from.split_once('@') {let alt=format!("{local}@aim.com");if store.messenger_contacts(&to).await.contains(&alt){alt}else{from.clone()}}else{from.clone()};
        let payload=format!("MIME-Version: 1.0\r\nContent-Type: text/plain; charset=UTF-8\r\n\r\n{text}");
        let frame=format!("MSG {display_from} {} {}\r\n{payload}",encode_msnp_name(&display_from),payload.len()).into_bytes();
        let mut rooms=self.rooms.lock().await;
        let existing=rooms.iter().find(|(_,m)|m.iter().any(|x|x.gateway_id==xfire_id) && m.iter().any(|x|x.email==to)).map(|(_,m)|m.iter().filter(|x|x.email==to).map(|x|x.gateway_id.clone()).collect::<Vec<_>>());
        if let Some(ids)=existing {drop(rooms);for id in ids {self.queue_switchboard(&id,frame.clone()).await;}return true}
        let mut pending=self.xfire_pending_rooms.lock().await;
        let expired=pending.iter().filter(|(_,p)|p.expires<=Instant::now()).map(|(k,_)|k.clone()).collect::<Vec<_>>();
        for key in expired {pending.remove(&key);rooms.remove(&key);}
        if let Some((_,p))=pending.iter_mut().find(|(room,p)|p.target==to && rooms.get(*room).is_some_and(|m|m.iter().any(|m|m.gateway_id==xfire_id))) {
            if p.frames.len()>=20 {return false} p.frames.push(frame);return true;
        }
        let room=self.new_room_id();let ticket=self.new_id(&to);
        rooms.insert(room.clone(),vec![ChatMember{gateway_id:xfire_id,email:display_from.clone(),nickname:display_from.clone()}]);
        pending.insert(room.clone(),XfirePending{target:to.clone(),expires:Instant::now()+TOKEN_TTL,frames:vec![frame]});drop(pending);drop(rooms);
        self.switchboard_tickets.lock().await.insert(ticket.clone(),SwitchboardTicket{email:to.clone(),nickname:target.nickname,room_id:Some(room.clone()),expires:Instant::now()+TOKEN_TTL});
        self.pending_presence.lock().await.entry(to).or_default().push(format!("RNG {room} messenger.hotmail.com:1863 CKI {ticket} {display_from} {}\r\n",encode_msnp_name(&display_from)));
        true
    }

    /// The administrator supplies an installer. Never fetch, execute, or embed it.
    async fn update_installer(&self) -> Option<Vec<u8>> {
        let path = self.update_dir.as_ref()?.join("setup.exe");
        let meta = tokio::fs::symlink_metadata(&path).await.ok()?;
        if !meta.file_type().is_file() || meta.len() < 2 || meta.len() > UPDATE_MAX { return None; }
        let file = tokio::fs::File::open(path).await.ok()?;
        let mut data = Vec::with_capacity(meta.len() as usize);
        file.take(UPDATE_MAX + 1).read_to_end(&mut data).await.ok()?;
        if data.len() as u64 > UPDATE_MAX || !data.starts_with(b"MZ") { return None; }
        Some(data)
    }

    async fn update_installer_available(&self) -> bool {
        let Some(dir) = self.update_dir.as_ref() else { return false; };
        let path = dir.join("setup.exe");
        let Ok(meta) = tokio::fs::symlink_metadata(&path).await else { return false; };
        if !meta.file_type().is_file() || meta.len() < 2 || meta.len() > UPDATE_MAX { return false; }
        let Ok(mut file) = tokio::fs::File::open(path).await else { return false; };
        let mut sig = [0u8; 2];
        file.read_exact(&mut sig).await.is_ok() && sig == *b"MZ"
    }

    async fn update_version(&self) -> Option<String> {
        let dir = self.update_dir.as_ref()?;
        let path = dir.join("version.txt");
        match tokio::fs::symlink_metadata(&path).await {
            Ok(meta) => {
                if !meta.file_type().is_file() || meta.len() > 64 { return None; }
                let version = tokio::fs::read_to_string(path).await.ok()?.trim().to_string();
                return crate::messenger_update::valid_version(&version).then_some(version);
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {},
            Err(_) => return None,
        }
        let path = dir.join("setup.exe");
        let meta = tokio::fs::symlink_metadata(&path).await.ok()?;
        if !meta.file_type().is_file() || meta.len() < 2 || meta.len() > UPDATE_MAX { return None; }
        let stamp = meta.modified().ok();
        let mut cache = self.update_cache.lock().await;
        if let Some((len, modified, loaded, version)) = cache.as_ref() {
            if *len == meta.len() && *modified == stamp && loaded.elapsed() < Duration::from_secs(30) { return version.clone(); }
        }
        // Blocking parsing and decompression never occupy a Tokio worker. It
        // is single-flight, size-bounded, and never writes or executes content.
        let version = tokio::task::spawn_blocking(move || {
            let file = std::fs::File::open(path).ok()?;
            let mut data = Vec::new();
            std::io::Read::read_to_end(&mut std::io::Read::take(file, UPDATE_MAX + 1), &mut data).ok()?;
            if data.len() as u64 > UPDATE_MAX { return None; }
            std::panic::catch_unwind(|| crate::messenger_update::detect_installer_version(&data)).ok().flatten()
        }).await.ok().flatten();
        *cache = Some((meta.len(), stamp, Instant::now(), version.clone()));
        version
    }

    /// Serve a native MSNP TCP connection (NS or SB) using the same protocol core as the HTTP gateway.
    /// Caller redirects legacy Messenger TCP endpoints here for dial-up profiles that use RetroWeb routing.
    pub async fn handle_native_connection(
        &self,
        stream: TcpStream,
        mail_store: &MailStore,
    ) -> std::io::Result<()> {
        let (read_half, mut writer) = stream.into_split();
        let mut reader = BufReader::new(read_half);
        let mut session = GatewaySession {
            id: self.new_id("native-msnp"),
            server: "NS".into(),
            dialect: 0,
            gateway_ip: String::new(),
            email: None,
            nickname: None,
            authenticated: false, room_id: None,
            bot_active: false,
            bot_email: None,
            active: Arc::new(AtomicBool::new(true)),
            closed: false,
            serial: 0,
            last_seen: Instant::now(),
        };
        let mut poll = tokio::time::interval(Duration::from_millis(200));
        let mut line = Vec::with_capacity(256);
        let result: std::io::Result<()> = async {
        loop {
            tokio::select! {
                read = reader.read_until(b'\n', &mut line) => {
                    let count = read?;
                    if count == 0 { break; }
                    if !line.ends_with(b"\r\n") { continue; }
                    let command = String::from_utf8_lossy(&line[..line.len()-2]).into_owned();
                    let fields = command.split_whitespace().map(str::to_owned).collect::<Vec<_>>();
                    if let Some(verb) = fields.first().filter(|v| matches!(v.as_str(), "VER" | "CVR" | "CVQ" | "USR" | "SYN" | "CHG" | "XFR" | "CAL" | "OUT")) {
                        // Never log command arguments: USR can contain a Passport token.
                        tracing::info!(command = %verb, "Messenger native command");
                    }
                    if (fields.first().is_some_and(|v| v.eq_ignore_ascii_case("USR"))
                        && fields.len() == 4
                        && !fields[2].eq_ignore_ascii_case("TWN")
                        && !fields[2].eq_ignore_ascii_case("MD5"))
                        || fields.first().is_some_and(|v| v.eq_ignore_ascii_case("ANS"))
                    {
                        session.server = "SB".into();
                    }
                    let mut frame = std::mem::take(&mut line);
                    if fields.first().is_some_and(|v| v.eq_ignore_ascii_case(&"MSG")) {
                        let length = fields.last().and_then(|v| v.parse::<usize>().ok()).unwrap_or(0);
                        if length > 1664 { return Ok(()); }
                        let start = frame.len();
                        // The advertised length is the whole payload. MSNP does
                        // not require a trailing CRLF after those bytes.
                        frame.resize(start + length, 0);
                        reader.read_exact(&mut frame[start..]).await?;
                    }
                    let response = self.process_gateway_body(&mut session, &frame, "", Some(mail_store)).await;
                    if !response.is_empty() { writer.write_all(&response).await?; writer.flush().await?; }
                    if session.closed { break; }
                }
                _ = poll.tick() => {
                    let mut events = self.take_pending_switchboard(&session.id).await;
                    if session.server == "NS" && session.authenticated {
                        if let Some(email) = session.email.as_deref() {
                            events.extend_from_slice(&self.take_pending_presence(email).await);
                        }
                    }
                    if !events.is_empty() { writer.write_all(&events).await?; writer.flush().await?; }
                }
            }
            session.last_seen = Instant::now();
        }
        Ok(())
        }.await;
        if session.server == "SB" {
            self.close_switchboard(&mut session).await;
        } else {
            self.close_notification(&mut session, Some(mail_store)).await;
        }
        result
    }

    /// Intercept the original MSN HTTP gateway and Passport Nexus/login URLs.
    /// Returns `None` for unrelated traffic so the ordinary proxy pipeline handles it.
    pub async fn handle_http(
        &self,
        host: &str,
        path_and_query: &str,
        req: &ParsedRequest,
        mail_store: &MailStore,
    ) -> Option<HttpResponse> {
        let host = host.trim_end_matches('.').to_ascii_lowercase();
        if host == "messenger.hotmail.com" {
            let path = path_and_query.split('?').next().unwrap_or("");
            if path == "/retroweb-messenger-update/setup.exe" {
                if !matches!(req.method.as_str(), "GET" | "HEAD") {
                    return Some(messenger_http_error(405, "Method Not Allowed"));
                }
                let Some(body) = self.update_installer().await else {
                    return Some(messenger_http_error(404, "Not Found"));
                };
                return Some(HttpResponse::ok("application/octet-stream", body, "messenger-update")
                    .with_header("Content-Disposition", "attachment; filename=\"setup.exe\"")
                    .with_header("Cache-Control", "no-store")
                    .with_header("X-Content-Type-Options", "nosniff"));
            }
            if path == "/retroweb-messenger-update/" {
                if !matches!(req.method.as_str(), "GET" | "HEAD") {
                    return Some(messenger_http_error(405, "Method Not Allowed"));
                }
                let text = b"<html><head><title>Messenger Update</title></head><body><h2>Messenger Update</h2><p>RetroWeb can serve the installer provided by your administrator. Check its origin and publisher before running it.</p><p><a href=\"/retroweb-messenger-update/setup.exe\">Download Messenger setup</a></p></body></html>";
                return Some(HttpResponse::ok("text/html; charset=us-ascii", text.to_vec(), "messenger-update-info").with_header("Cache-Control", "no-store"));
            }
        }
        if host == "nexus.passport.com" && path_and_query.split('?').next()? == "/rdr/pprdr.asp" {
            tracing::info!("Messenger Passport discovery request");
            return Some(
                HttpResponse::ok("text/plain", Vec::new(), "messenger-passport-nexus")
                    .with_header("PassportURLs", "DALogin=https://login.passport.com/login")
                    .with_header("Cache-Control", "no-store"),
            );
        }
        if matches!(
            host.as_str(),
            "login.passport.com" | "loginnet.passport.com"
        ) && path_and_query
            .split('?')
            .next()
            .is_some_and(|p| p == "/login" || p == "/")
        {
            return Some(self.handle_passport_login(req, mail_store).await);
        }
        if GATEWAY_HOSTS.contains(&host.as_str())
            && path_and_query.split('?').next()? == GATEWAY_PATH
        {
            return Some(self.handle_gateway(path_and_query, req, mail_store).await);
        }
        None
    }

    async fn handle_passport_login(
        &self,
        req: &ParsedRequest,
        mail_store: &MailStore,
    ) -> HttpResponse {
        let Some((email, password)) = req
            .header("authorization")
            .and_then(parse_passport_credentials)
        else {
            tracing::info!("Messenger Passport login rejected: missing or malformed credentials");
            return passport_error("Passport1.4 da-status=failed");
        };
        let Some(account) = mail_store
            .authenticate(&email, &password, Some(MailProvider::Hotmail))
            .await
            .filter(|account| account.provider == MailProvider::Hotmail)
        else {
            tracing::info!("Messenger Passport login rejected: account authentication failed");
            return passport_error(
                "Passport1.4 da-status=failed,cbtxt=Invalid%20email%20or%20password",
            );
        };

        tracing::info!("Messenger Passport login accepted");
        let token = self.new_id(&account.email);
        self.login_tokens.lock().await.insert(
            token.clone(),
            LoginToken {
                email: account.email,
                nickname: account.full_name,
                expires: Instant::now() + TOKEN_TTL,
            },
        );
        HttpResponse::ok("text/plain", Vec::new(), "messenger-passport-login")
            .with_header(
                "Authentication-Info",
                format!("Passport1.4 da-status=success,from-PP='{token}'"),
            )
            .with_header("Cache-Control", "no-store")
    }

    async fn handle_gateway(
        &self,
        path_and_query: &str,
        req: &ParsedRequest,
        mail_store: &MailStore,
    ) -> HttpResponse {
        if !req.method.eq_ignore_ascii_case("POST") {
            return messenger_http_error(405, "Method Not Allowed");
        }
        let query = path_and_query.split_once('?').map(|(_, q)| q).unwrap_or("");
        let params = parse_query_params(query);
        let action = params.get("Action").map(String::as_str).unwrap_or("");
        let user_agent = req.header("user-agent").unwrap_or("");
        // Only log the command verb, never credentials, tokens, or message bodies.
        let verb = req.body.split(|b| b.is_ascii_whitespace()).next()
            .and_then(|v| std::str::from_utf8(v).ok())
            .filter(|v| matches!(*v, "VER" | "CVR" | "CVQ" | "USR" | "SYN" | "CHG" | "XFR" | "CAL" | "OUT"))
            .unwrap_or("poll/other");
        tracing::info!(command = verb, "Messenger HTTP gateway request");
        let gateway_ip = params
            .get("IP")
            .filter(|ip| !ip.is_empty())
            .cloned()
            .unwrap_or_else(|| "messenger.hotmail.com".to_string());

        let (session_id, response_body, response_gw_ip, closed) = if action.eq_ignore_ascii_case("open") {
            let server = params.get("Server").cloned().unwrap_or_default();
            if !server.eq_ignore_ascii_case("NS") && !server.eq_ignore_ascii_case("SB") {
                return messenger_http_error(400, "Unsupported Messenger server type");
            }
            let session_id = self.new_id(&format!("{}:{gateway_ip}", server));
            let mut session = GatewaySession {
                id: session_id.clone(),
                server: server.to_ascii_uppercase(),
                dialect: 0,
                gateway_ip: gateway_ip.clone(),
                email: None,
                nickname: None,
                authenticated: false, room_id: None,
                bot_active: false,
                bot_email: None,
                active: Arc::new(AtomicBool::new(true)),
                closed: false,
                serial: 0,
                last_seen: Instant::now(),
            };
            let mut response = self
                .process_gateway_body(&mut session, &req.body, user_agent, Some(mail_store))
                .await;
            response.extend_from_slice(&self.take_pending_switchboard(&session_id).await);
            if session.server == "NS" && session.authenticated {
                if let Some(email) = session.email.as_deref() {
                    response.extend_from_slice(&self.take_pending_presence(email).await);
                }
            }
            let closed = session.closed;
            if !closed {
                self.sessions.lock().await.insert(session_id.clone(), session);
            }
            (session_id, response, gateway_ip.clone(), closed)
        } else {
            let Some(session_id) = params.get("SessionID").cloned() else {
                return messenger_http_error(400, "Missing Messenger SessionID");
            };
            let mut sessions = self.sessions.lock().await;
            let expired: Vec<String> = sessions.iter().filter(|(_, session)| session.last_seen.elapsed() >= SESSION_TTL).map(|(id, _)| id.clone()).collect();
            for id in expired {
                if let Some(mut stale) = sessions.remove(&id) {
                    if stale.server == "SB" { self.close_switchboard(&mut stale).await; }
                    else { self.close_notification(&mut stale, Some(mail_store)).await; }
                }
            }
            let Some(session) = sessions.get_mut(&session_id) else {
                return messenger_http_error(410, "Messenger session expired");
            };
            session.last_seen = Instant::now();
            let mut response = self
                .process_gateway_body(session, &req.body, user_agent, Some(mail_store))
                .await;
            if action.eq_ignore_ascii_case("close") {
                if session.server == "SB" { self.close_switchboard(session).await; }
                else { self.close_notification(session, Some(mail_store)).await; }
            }
            response.extend_from_slice(&self.take_pending_switchboard(&session.id).await);
            if session.server == "NS" && session.authenticated {
                if let Some(email) = session.email.as_deref() {
                    response.extend_from_slice(&self.take_pending_presence(email).await);
                }
            }
            let response_gw_ip = session.gateway_ip.clone();
            let closed = session.closed;
            if closed { sessions.remove(&session_id); }
            (session_id, response, response_gw_ip, closed)
        };

        HttpResponse::ok(
            "application/x-msn-messenger",
            response_body,
            "messenger-http-gateway",
        )
        .with_header(
            "X-MSN-Messenger",
            format!("SessionID={session_id}; GW-IP={response_gw_ip}{}", if closed { "; Session=close" } else { "" }),
        )
        .with_header("Cache-Control", "no-store")
        .with_header("Pragma", "no-cache")
    }

    async fn queue_switchboard(&self, session_id: &str, event: Vec<u8>) {
        self.pending_switchboard
            .lock()
            .await
            .entry(session_id.to_string())
            .or_default()
            .push(event);
    }

    async fn take_pending_switchboard(&self, session_id: &str) -> Vec<u8> {
        let mut pending = self.pending_switchboard.lock().await;
        pending.remove(session_id).unwrap_or_default().concat()
    }

    async fn take_pending_presence(&self, email: &str) -> Vec<u8> {
        let mut pending = self.pending_presence.lock().await;
        let events = pending
            .remove(&email.to_ascii_lowercase())
            .unwrap_or_default();
        events.concat().into_bytes()
    }

    async fn process_gateway_body(
        &self,
        session: &mut GatewaySession,
        body: &[u8],
        _user_agent: &str,
        mail_store: Option<&MailStore>,
    ) -> Vec<u8> {
        if session.server == "SB" {
            return self
                .process_switchboard_body(session, body)
                .await;
        }
        let mut output = Vec::new();
        let text = String::from_utf8_lossy(body);
        for raw_line in text.lines() {
            let line = raw_line.trim_end_matches('\r').trim();
            if line.is_empty() {
                continue;
            }
            let mut fields = line.split_whitespace();
            let command = fields.next().unwrap_or("").to_ascii_uppercase();
            let args = fields.collect::<Vec<_>>();
            if !session.authenticated && !matches!(command.as_str(), "VER" | "CVR" | "CVQ" | "USR" | "OUT" | "PNG") {
                let trid = args.first().copied().unwrap_or("0");
                output.extend_from_slice(format!("911 {trid}\r\n").as_bytes());
                continue;
            }
            if session.dialect == 1 && !matches!(command.as_str(), "CVQ" | "OUT") {
                let trid = args.first().copied().unwrap_or("0");
                output.extend_from_slice(format!("715 {trid}\r\n").as_bytes());
                continue;
            }
            let reply = match (session.server.as_str(), command.as_str()) {
                ("NS", "VER") => {
                    let trid = args.first().copied().unwrap_or("0");
                    let has_msnp9 = args.iter().skip(1).any(|v| v.eq_ignore_ascii_case("MSNP9"));
                    let has_msnp8 = args.iter().skip(1).any(|v| v.eq_ignore_ascii_case("MSNP8"));
                    let selected = if has_msnp9 {
                        Some(9)
                    } else if has_msnp8 {
                        Some(8)
                    } else {
                        None
                    };
                    if let Some(dialect) = selected {
                        session.dialect = dialect;
                        if dialect == 8 {
                            Some(format!("VER {trid} MSNP8 CVR0\r\n"))
                        } else {
                            Some(format!("VER {trid} MSNP9\r\n"))
                        }
                    } else if args.iter().skip(1).any(|v| v.eq_ignore_ascii_case("CVR0"))
                        && args.iter().skip(1).any(|v| matches!(v.to_ascii_uppercase().as_str(), "MSNP2" | "MSNP3" | "MSNP4" | "MSNP5" | "MSNP6" | "MSNP7"))
                        && self.update_version().await.is_some() && self.update_installer_available().await
                    {
                        // CVR0 is the historical update-only fallback, not a
                        // claim that MSNP7 sign-in is implemented.
                        session.dialect = 1;
                        Some(format!("VER {trid} CVR0\r\n"))
                    } else {
                        Some(format!("VER {trid} 0\r\n"))
                    }
                }
                ("NS", "CVQ") => {
                    let trid = args.first().copied().unwrap_or("0");
                    // Only answer after the update-only VER exchange. No login,
                    // spoofed MSNP7 support or account access occurs here.
                    if session.dialect != 1 || args.len() < 7 || !self.update_installer_available().await {
                        Some(format!("731 {trid}\r\n"))
                    } else if let Some(version) = self.update_version().await {
                        session.closed = true;
                        Some(format!("CVQ {trid} {version} {version} {version} {UPDATE_DOWNLOAD} {UPDATE_INFO}\r\n"))
                    } else {
                        Some(format!("731 {trid}\r\n"))
                    }
                }
                ("NS", "CVR") => {
                    let trid = args.first().copied().unwrap_or("0");
                    let client_version = args.get(6).copied().unwrap_or("6.0.0602");
                    Some(format!(
                        "CVR {trid} {client_version} {client_version} 1.0.0863 http://messenger.msn.com http://messenger.msn.com\r\n"
                    ))
                }
                ("NS", "USR") => {
                    let trid = args.first().copied().unwrap_or("0");
                    let auth = args.get(1).copied().unwrap_or("");
                    let stage = args.get(2).copied().unwrap_or("");
                    if auth.eq_ignore_ascii_case("TWN") && stage.eq_ignore_ascii_case("I") {
                        if session.authenticated {
                            Some(format!("911 {trid}\r\n"))
                        } else if let Some(email) = args.get(3) {
                            // A claimed username is not an authenticated account.
                            session.authenticated = false;
                            session.nickname = None;
                            session.email = Some(email.to_ascii_lowercase());
                            Some(format!(
                                "USR {trid} TWN S ct=1,rver=1,wp=FS_40SEC_0_COMPACT,lc=1,id=1\r\n"
                            ))
                        } else {
                            Some(format!("911 {trid}\r\n"))
                        }
                    } else if auth.eq_ignore_ascii_case("TWN") && stage.eq_ignore_ascii_case("S") {
                        let supplied = args.get(3).copied().unwrap_or("");
                        match self.consume_login_token(supplied).await {
                            Some((email, account_name))
                                if session.email.as_deref() == Some(email.as_str()) =>
                            {
                                let nickname = self
                                    .nicknames
                                    .lock()
                                    .await
                                    .get(&email)
                                    .cloned()
                                    .unwrap_or(account_name);
                                session.email = Some(email.clone());
                                session.nickname = Some(nickname.clone());
                                session.authenticated = true;
                                tracing::info!(dialect = session.dialect, "Messenger MSNP sign-in accepted");
                                Some(format!(
                                    "USR {trid} OK {email} {} 1 0\r\n{}",
                                    encode_msnp_name(&nickname),
                                    profile_message(&email),
                                ))
                            }
                            _ => {
                                tracing::info!("Messenger MSNP sign-in rejected: invalid or mismatched ticket");
                                Some(format!("911 {trid}\r\n"))
                            },
                        }
                    } else {
                        Some(format!("911 {trid}\r\n"))
                    }
                }
                ("NS", "SYN") => {
                    let trid = args.first().copied().unwrap_or("0");
                    let requested_serial = args
                        .get(1)
                        .and_then(|value| value.parse::<u32>().ok())
                        .unwrap_or(session.serial);
                    session.serial = requested_serial.wrapping_add(1);
                    let serial = session.serial;
                    let mut contact_list = String::new();
                    let mut group_list = String::from("LSG 0 Other%20Contacts 0\r\n");
                    let mut group_count = 1;
                    if let (Some(store), Some(email)) = (mail_store, session.email.as_deref()) {
                        let (groups, assignments) = store.messenger_group_snapshot(email).await;
                        let mut groups = groups.into_iter().collect::<Vec<_>>();
                        groups.sort_by_key(|(id, _)| id.parse::<u32>().unwrap_or(u32::MAX));
                        for (id, name) in groups {
                            group_list.push_str(&format!("LSG {id} {} 0\r\n", encode_msnp_name(&name)));
                            group_count += 1;
                        }
                        let contacts = store.messenger_contacts(email).await;
                        tracing::info!(%email, contact_count = contacts.len(), "synchronizing Messenger roster");
                        for contact in &contacts {
                            let name = if contact == "echo@hotmail.com" {
                                "Echo Bot".to_string()
                            } else {
                                store
                                    .messenger_contact_name(email, contact)
                                    .await
                                    .unwrap_or_else(|| contact.clone())
                            };
                            tracing::info!(%email, %contact, %name, "sending Messenger roster entry");
                            contact_list.push_str(&format!(
                                "LST {} {} 1 {}\r\n",
                                contact,
                                encode_msnp_name(&name),
                                assignments.get(contact).filter(|g| !g.is_empty()).map(|g| g.join(",")).unwrap_or_else(|| "0".into())
                            ));
                        }
                    }
                    let count = contact_list.lines().count();
                    Some(format!(
                        "SYN {trid} {serial} {count} {group_count}\r\nGTC A\r\nBLP AL\r\n{group_list}{contact_list}"
                    ))
                }
                ("NS", "XFR") => {
                    let trid = args.first().copied().unwrap_or("0");
                    let destination = args.get(1).copied().unwrap_or("");
                    if destination.eq_ignore_ascii_case("SB") {
                        if let (Some(email), Some(nickname)) =
                            (session.email.clone(), session.nickname.clone())
                        {
                            let ticket = self.new_id(&email);
                            self.switchboard_tickets.lock().await.insert(
                                ticket.clone(),
                                SwitchboardTicket {
                                    email,
                                    nickname,
                                    room_id: None,
                                    expires: Instant::now() + TOKEN_TTL,
                                },
                            );
                            Some(format!(
                                "XFR {trid} SB messenger.hotmail.com:1863 CKI {ticket}\r\n"
                            ))
                        } else {
                            Some(format!("911 {trid}\r\n"))
                        }
                    } else {
                        Some(format!("217 {trid}\r\n"))
                    }
                }
                ("NS", "ADG" | "REG" | "RMG") => {
                    let trid = args.first().copied().unwrap_or("0");
                    let owner = session.email.as_deref().unwrap_or("");
                    let id = if command == "ADG" { "" } else { args.get(1).copied().unwrap_or("") };
                    let name_token = if command == "ADG" { args.get(1) } else { args.get(2) }.copied().unwrap_or("");
                    let name = percent_decode_str(name_token).decode_utf8_lossy().to_string();
                    let action = match command.as_str() { "ADG" => "add", "REG" => "rename", _ => "remove" };
                    let result = if let Some(store) = mail_store { store.messenger_group_update(owner, action, id, &name).await } else { Err(500) };
                    match result {
                        Ok(group_id) => {
                            session.serial = session.serial.wrapping_add(1);
                            let serial = session.serial;
                            Some(match command.as_str() {
                                "ADG" => format!("ADG {trid} {serial} {} {group_id} 0\r\n", encode_msnp_name(&name)),
                                "REG" => format!("REG {trid} {serial} {group_id} {} 0\r\n", encode_msnp_name(&name)),
                                _ => format!("RMG {trid} {serial} {group_id}\r\n"),
                            })
                        }
                        Err(code) => Some(format!("{code} {trid}\r\n")),
                    }
                }
                ("NS", "ADD") => {
                    let trid = args.first().copied().unwrap_or("0");
                    let list = args.get(1).copied().unwrap_or("");
                    let email = args.get(2).copied().unwrap_or("").to_ascii_lowercase();
                    if list.eq_ignore_ascii_case("FL") && email.contains('@') {
                        let nickname = args.get(3).copied().unwrap_or("");
                        let group_id = args.get(4).copied();
                        if let (Some(store), Some(owner), Some(group)) = (mail_store, session.email.as_deref(), group_id) {
                            let (groups, _) = store.messenger_group_snapshot(owner).await;
                            if group != "0" && !groups.contains_key(group) {
                                output.extend_from_slice(format!("224 {trid}\r\n").as_bytes());
                                continue;
                            }
                        }
                        let nickname = percent_decode_str(&nickname)
                            .decode_utf8_lossy()
                            .trim()
                            .chars()
                            .take(48)
                            .collect::<String>();
                        if let (Some(store), Some(owner)) = (mail_store, session.email.as_deref()) {
                            if let Err(error) = store
                                .update_messenger_profile(owner, None, Some(&email))
                                .await
                            {
                                tracing::warn!(%owner, %email, %error, "could not persist Messenger contact add");
                                output.extend_from_slice(format!("500 {trid}\r\n").as_bytes());
                                continue;
                            } else {
                                tracing::info!(%owner, %email, "persisted Messenger contact add");
                            }
                            if !nickname.is_empty() && email != "echo@hotmail.com" {
                                if let Err(error) = store
                                    .rename_messenger_contact(owner, &email, &nickname)
                                    .await
                                {
                                    tracing::warn!(%owner, %error, "could not persist Messenger contact name");
                                }
                            }
                        }
                        if let (Some(store), Some(owner), Some(group)) = (mail_store, session.email.as_deref(), group_id) {
                            if let Err(code) = store.messenger_group_update(owner, "assign", group, &email).await {
                                output.extend_from_slice(format!("{code} {trid}\r\n").as_bytes());
                                continue;
                            }
                        }
                        session.serial = session.serial.wrapping_add(1);
                        let displayed = if email == "echo@hotmail.com" {
                            "Echo Bot".to_string()
                        } else if nickname.is_empty() {
                            email.clone()
                        } else {
                            nickname
                        };
                        let mut response = format!(
                            "ADD {trid} FL {} {} {}\r\n",
                            session.serial,
                            email,
                            encode_msnp_name(&displayed)
                        );
                        if let Some(group) = group_id {
                            response.truncate(response.len() - 2);
                            response.push_str(&format!(" {group}\r\n"));
                        }
                        if email == "echo@hotmail.com" {
                            let state = PresenceState { status: "NLN".into(), nickname: "Echo Bot".into(), capabilities: "0".into(), msn_object: None, dialect: session.dialect };
                            response.push_str(&presence_wire("NLN", None, &email, &state, session.dialect));
                        } else if let Some(bots) = &self.bots {
                            if let Some(bot) = bots.get(&email).await {
                                let state = PresenceState { status: "NLN".into(), nickname: configured_bot_name(&bot), capabilities: if bot.avatar_png.is_some() { "268435456" } else { "0" }.into(), msn_object: crate::msn_avatar::Avatar::from_bot(&bot).map(|a| a.wire_object()), dialect: session.dialect };
                                response.push_str(&presence_wire("NLN", None, &email, &state, session.dialect));
                            }
                        }
                        if self.aim_peer_key(&email).await.is_some() {
                            let state=PresenceState{status:"NLN".into(),nickname:email.clone(),capabilities:"0".into(),msn_object:None,dialect:session.dialect};
                            response.push_str(&presence_wire("NLN",None,&email,&state,session.dialect));
                        }
                        Some(response)
                    } else {
                        Some(format!("205 {trid}\r\n"))
                    }
                }
                ("NS", "REM") => {
                    let trid = args.first().copied().unwrap_or("0");
                    let list = args.get(1).copied().unwrap_or("");
                    let email = args.get(2).copied().unwrap_or("").to_ascii_lowercase();
                    if list.eq_ignore_ascii_case("FL") && email.contains('@') {
                        if let (Some(store), Some(owner)) = (mail_store, session.email.as_deref()) {
                            if let Some(group) = args.get(3) {
                                if let Err(code) = store.messenger_group_update(owner, "unassign", group, &email).await {
                                    output.extend_from_slice(format!("{code} {trid}\r\n").as_bytes());
                                    continue;
                                }
                            } else if let Err(error) = store.remove_messenger_contact(owner, &email).await {
                                tracing::warn!(%owner, %email, %error, "could not persist Messenger contact removal");
                                output.extend_from_slice(format!("500 {trid}\r\n").as_bytes());
                                continue;
                            }
                        }
                        session.serial = session.serial.wrapping_add(1);
                        Some(format!("REM {trid} FL {} {email}{}\r\n", session.serial, args.get(3).map(|g| format!(" {g}")).unwrap_or_default()))
                    } else {
                        Some(format!("205 {trid}\r\n"))
                    }
                }
                ("NS", "ADC") => {
                    let trid = args.first().copied().unwrap_or("0");
                    let list = args.get(1).copied().unwrap_or("");
                    let contact = args
                        .iter()
                        .find_map(|field| field.strip_prefix("N="))
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    let supplied_name = args
                        .iter()
                        .find_map(|field| field.strip_prefix("F="))
                        .map(|name| percent_decode_str(name).decode_utf8_lossy().into_owned());
                    if list.eq_ignore_ascii_case("FL") && contact.contains('@') {
                        if let (Some(store), Some(owner)) = (mail_store, session.email.as_deref()) {
                            if let Err(error) = store
                                .update_messenger_profile(owner, None, Some(&contact))
                                .await
                            {
                                tracing::warn!(%owner, %error, "could not persist Messenger contact add");
                            }
                            if let Some(name) = supplied_name.as_deref() {
                                let _ = store.rename_messenger_contact(owner, &contact, name).await;
                            }
                        }
                        let displayed = if contact == "echo@hotmail.com" {
                            "Echo Bot"
                        } else {
                            supplied_name.as_deref().unwrap_or(&contact)
                        };
                        let mut response=format!(
                            "ADC {trid} FL N={contact} F={}\r\n",
                            encode_msnp_name(displayed)
                        );
                        if self.aim_peer_key(&contact).await.is_some() {
                            let state=PresenceState{status:"NLN".into(),nickname:contact.clone(),capabilities:"0".into(),msn_object:None,dialect:session.dialect};
                            response.push_str(&presence_wire("NLN",None,&contact,&state,session.dialect));
                        }
                        Some(response)
                    } else {
                        Some(format!("500 {trid}\r\n"))
                    }
                }
                ("NS", "REA") => {
                    let trid = args.first().copied().unwrap_or("0");
                    let target = args.get(1).copied().unwrap_or("");
                    let raw_name = args.get(2..).unwrap_or(&[]).join(" ");
                    let name = percent_decode_str(&raw_name)
                        .decode_utf8_lossy()
                        .trim()
                        .chars()
                        .take(48)
                        .collect::<String>();
                    if let Some(email) = session.email.as_deref() {
                        if target.eq_ignore_ascii_case(email) && !name.is_empty() {
                            self.nicknames
                                .lock()
                                .await
                                .insert(email.to_ascii_lowercase(), name.clone());
                            if let Some(store) = mail_store {
                                let _ = store
                                    .update_messenger_profile(email, Some(&name), None)
                                    .await;
                            }
                            session.nickname = Some(name.clone());
                            session.serial = session.serial.wrapping_add(1);
                            Some(format!(
                                "REA {trid} {} {email} {}\r\n",
                                session.serial,
                                encode_msnp_name(&name)
                            ))
                        } else if let (Some(store), Some(owner)) =
                            (mail_store, session.email.as_deref())
                        {
                            if store
                                .messenger_contacts(owner)
                                .await
                                .iter()
                                .any(|item| item.eq_ignore_ascii_case(target))
                            {
                                if store
                                    .rename_messenger_contact(owner, target, &name)
                                    .await
                                    .is_ok()
                                {
                                    session.serial = session.serial.wrapping_add(1);
                                    Some(format!(
                                        "REA {trid} {} {} {}\r\n",
                                        session.serial,
                                        target,
                                        encode_msnp_name(&name)
                                    ))
                                } else {
                                    Some(format!("217 {trid}\r\n"))
                                }
                            } else {
                                Some(format!("217 {trid}\r\n"))
                            }
                        } else {
                            Some(format!("217 {trid}\r\n"))
                        }
                    } else {
                        Some(format!("911 {trid}\r\n"))
                    }
                }
                ("NS", "PRP") => {
                    let trid = args.first().copied().unwrap_or("0");
                    let key = args.get(1).copied().unwrap_or("");
                    if key.eq_ignore_ascii_case("MFN") {
                        if let Some(email) = session.email.as_deref() {
                            let raw_name = args.get(2..).unwrap_or(&[]).join(" ");
                            let nickname = percent_decode_str(&raw_name)
                                .decode_utf8_lossy()
                                .trim()
                                .chars()
                                .take(48)
                                .collect::<String>();
                            if !nickname.is_empty() {
                                self.nicknames
                                    .lock()
                                    .await
                                    .insert(email.to_ascii_lowercase(), nickname.clone());
                                if let Some(store) = mail_store {
                                    let _ = store
                                        .update_messenger_profile(email, Some(&nickname), None)
                                        .await;
                                }
                            }
                            let value = if nickname.is_empty() {
                                self.nicknames
                                    .lock()
                                    .await
                                    .get(&email.to_ascii_lowercase())
                                    .cloned()
                                    .unwrap_or_else(|| email.to_string())
                            } else {
                                nickname
                            };
                            session.nickname = Some(value);
                            Some(format!("ACK {trid} PRP\r\n"))
                        } else {
                            Some(format!("911 {trid}\r\n"))
                        }
                    } else {
                        Some(format!(
                            "PRP {trid} {key} {}\r\n",
                            args.get(2).copied().unwrap_or("")
                        ))
                    }
                }
                ("NS", "CHG") => {
                    let trid = args.first().copied().unwrap_or("0");
                    let status = args.get(1).copied().unwrap_or("NLN");
                    let capabilities = args.get(2).copied().unwrap_or("0");
                    let object = args.get(3).copied();
                    let mut response = if session.dialect >= 9 {
                        if let Some(object) = object {
                            format!("CHG {trid} {status} {capabilities} {object}\r\n")
                        } else {
                            format!("CHG {trid} {status} {capabilities}\r\n")
                        }
                    } else {
                        format!("CHG {trid} {status} {capabilities}\r\n")
                    };
                    let owner = session.email.as_deref().unwrap_or("").to_ascii_lowercase();
                    let owner_name = session.nickname.clone().unwrap_or_else(|| owner.clone());
                    let is_online =
                        !status.eq_ignore_ascii_case("FLN") && !status.eq_ignore_ascii_case("HDN");
                    if !owner.is_empty() {
                        if is_online {
                            self.presence
                                .lock()
                                .await
                                .insert(owner.clone(), PresenceState {
                                    status: status.to_string(), nickname: owner_name.clone(),
                                    capabilities: capabilities.to_string(), msn_object: object.map(str::to_string), dialect: session.dialect,
                                });
                        } else {
                            self.presence.lock().await.remove(&owner);
                        }
                        if let Some(store) = mail_store {
                            let owner_contacts = store.messenger_contacts(&owner).await;
                            let online_users = self
                                .presence
                                .lock()
                                .await
                                .iter()
                                .map(|(email, state)| (email.clone(), state.clone()))
                                .collect::<Vec<_>>();
                            for contact in &owner_contacts {
                                if contact == "echo@hotmail.com" && is_online {
                                    let state = PresenceState { status: "NLN".into(), nickname: "Echo Bot".into(), capabilities: "0".into(), msn_object: None, dialect: session.dialect };
                                    response.push_str(&presence_wire("ILN", Some(trid), contact, &state, session.dialect));
                                } else if let Some(bot) = if is_online { if let Some(bots) = &self.bots { bots.get(contact).await } else { None } } else { None } {
                                    let state = PresenceState { status: "NLN".into(), nickname: configured_bot_name(&bot), capabilities: if bot.avatar_png.is_some() { "268435456" } else { "0" }.into(), msn_object: crate::msn_avatar::Avatar::from_bot(&bot).map(|a| a.wire_object()), dialect: session.dialect };
                                    response.push_str(&presence_wire("ILN", Some(trid), contact, &state, session.dialect));
                                } else if self.aim_peer_key(contact).await.is_some() {
                                    let state=PresenceState{status:"NLN".into(),nickname:contact.clone(),capabilities:"0".into(),msn_object:None,dialect:session.dialect};
                                    response.push_str(&presence_wire("ILN",Some(trid),contact,&state,session.dialect));
                                } else if let Some((_, contact_state)) =
                                    online_users.iter().find(|(email, _)| email == contact)
                                {
                                    response.push_str(&presence_wire("ILN", Some(trid), contact, contact_state, session.dialect));
                                }
                            }
                            for (peer, peer_state) in online_users {
                                if peer == owner {
                                    continue;
                                }
                                if store
                                    .messenger_contacts(&peer)
                                    .await
                                    .iter()
                                    .any(|item| item == &owner)
                                {
                                    let event = if is_online {
                                        presence_wire("NLN", None, &owner, &PresenceState {
                                            status: status.to_string(), nickname: owner_name.clone(),
                                            capabilities: capabilities.to_string(), msn_object: object.map(str::to_string), dialect: session.dialect,
                                        }, peer_state.dialect)
                                    } else {
                                        format!("FLN {owner}\r\n")
                                    };
                                    self.pending_presence
                                        .lock()
                                        .await
                                        .entry(peer)
                                        .or_default()
                                        .push(event);
                                }
                            }
                        }
                    }
                    Some(response)
                }
                ("NS", "PNG") => Some("QNG 60\r\n".to_string()),
                ("NS", "OUT") => {
                    self.close_notification(session, mail_store).await;
                    Some("OUT\r\n".to_string())
                }
                ("SB", "VER") => {
                    let trid = args.first().copied().unwrap_or("0");
                    Some(format!("VER {trid} MSNP8 CVR0\r\n"))
                }
                _ => None,
            };
            if let Some(reply) = reply {
                output.extend_from_slice(reply.as_bytes());
            }
            if session.closed { break; }
        }
        output
    }

    async fn process_switchboard_body(
        &self,
        session: &mut GatewaySession,
        body: &[u8],
    ) -> Vec<u8> {
        let mut output = Vec::new();
        let mut pos = 0usize;
        while pos < body.len() {
            let Some(line_end_rel) = body[pos..].windows(2).position(|w| w == b"\r\n") else {
                break;
            };
            let line_end = pos + line_end_rel;
            let line = String::from_utf8_lossy(&body[pos..line_end]);
            pos = line_end + 2;
            let mut fields = line.split_whitespace();
            let command = fields.next().unwrap_or("").to_ascii_uppercase();
            let args = fields.collect::<Vec<_>>();
            match command.as_str() {
                "VER" => {
                    let trid = args.first().copied().unwrap_or("0");
                    let has_msnp9 = args.iter().skip(1).any(|v| v.eq_ignore_ascii_case("MSNP9"));
                    let has_msnp8 = args.iter().skip(1).any(|v| v.eq_ignore_ascii_case("MSNP8"));
                    let selected = if has_msnp9 {
                        Some(9)
                    } else if has_msnp8 {
                        Some(8)
                    } else {
                        None
                    };
                    if let Some(dialect) = selected {
                        session.dialect = dialect;
                        let reply = if dialect == 8 {
                            format!("VER {trid} MSNP8 CVR0\r\n")
                        } else {
                            format!("VER {trid} MSNP9\r\n")
                        };
                        output.extend_from_slice(reply.as_bytes());
                    } else {
                        output.extend_from_slice(format!("VER {trid} 0\r\n").as_bytes());
                    }
                }
                "USR" => {
                    let trid = args.first().copied().unwrap_or("0");
                    if session.authenticated { output.extend_from_slice(format!("911 {trid}\r\n").as_bytes()); continue; }
                    let email = args.get(1).copied().unwrap_or("").to_ascii_lowercase();
                    let ticket = args.get(2).copied().unwrap_or("");
                    let mut tickets = self.switchboard_tickets.lock().await;
                    tickets.retain(|_, record| record.expires > Instant::now());
                    if let Some(record) = tickets.remove(ticket) {
                        if record.email.eq_ignore_ascii_case(&email) && record.room_id.is_none() {
                            session.email = Some(email.clone());
                            session.nickname = Some(record.nickname.clone());
                            session.authenticated = true;
                            let room_id = self.new_room_id();
                            session.room_id = Some(room_id.clone());
                            self.rooms.lock().await.insert(
                                room_id,
                                vec![ChatMember {
                                    gateway_id: session.id.clone(),
                                    email: email.clone(),
                                    nickname: record.nickname.clone(),
                                }],
                            );
                            output.extend_from_slice(
                                format!(
                                    "USR {trid} OK {email} {}\r\n",
                                    encode_msnp_name(&record.nickname)
                                )
                                .as_bytes(),
                            );
                        } else {
                            output.extend_from_slice(format!("911 {trid}\r\n").as_bytes());
                        }
                    } else {
                        output.extend_from_slice(format!("911 {trid}\r\n").as_bytes());
                    }
                }
                "ANS" => {
                    let trid = args.first().copied().unwrap_or("0");
                    if session.authenticated { output.extend_from_slice(format!("911 {trid}\r\n").as_bytes()); continue; }
                    let email = args.get(1).copied().unwrap_or("").to_ascii_lowercase();
                    let ticket = args.get(2).copied().unwrap_or("");
                    let room_id = args.get(3).copied().unwrap_or("");
                    let mut tickets = self.switchboard_tickets.lock().await;
                    tickets.retain(|_, record| record.expires > Instant::now());
                    if let Some(record) = tickets.remove(ticket) {
                        if record.email.eq_ignore_ascii_case(&email)
                            && record.room_id.as_deref() == Some(room_id)
                        {
                            let mut rooms = self.rooms.lock().await;
                            if let Some(members) = rooms.get_mut(room_id) {
                                session.email = Some(email.clone());
                                session.nickname = Some(record.nickname.clone());
                                session.authenticated = true;
                                session.room_id = Some(room_id.to_string());
                                let existing = members.clone();
                                let total = existing.len();
                                for (index, member) in existing.iter().enumerate() {
                                    output.extend_from_slice(
                                        format!(
                                            "IRO {trid} {} {} {} {}\r\n",
                                            index + 1,
                                            total,
                                            member.email,
                                            encode_msnp_name(&member.nickname)
                                        )
                                        .as_bytes(),
                                    );
                                }
                                members.push(ChatMember {
                                    gateway_id: session.id.clone(),
                                    email: email.clone(),
                                    nickname: record.nickname.clone(),
                                });
                                drop(rooms);
                                output.extend_from_slice(format!("ANS {trid} OK\r\n").as_bytes());
                                if let Some(pending)=self.aim_pending_rooms.lock().await.remove(room_id) {for frame in pending.frames {output.extend_from_slice(&frame);}}
                                if let Some(pending)=self.xfire_pending_rooms.lock().await.remove(room_id) {for frame in pending.frames {output.extend_from_slice(&frame);}}
                                for member in existing {
                                    if member.gateway_id.starts_with("aim:") { continue; }
                                    self.queue_switchboard(
                                        &member.gateway_id,
                                        format!(
                                            "JOI {email} {}\r\n",
                                            encode_msnp_name(&record.nickname)
                                        )
                                        .into_bytes(),
                                    )
                                    .await;
                                }
                            } else {
                                output.extend_from_slice(format!("911 {trid}\r\n").as_bytes());
                            }
                        } else {
                            output.extend_from_slice(format!("911 {trid}\r\n").as_bytes());
                        }
                    } else {
                        output.extend_from_slice(format!("911 {trid}\r\n").as_bytes());
                    }
                }
                "CAL" => {
                    let trid = args.first().copied().unwrap_or("0");
                    let contact = args.get(1).copied().unwrap_or("").to_ascii_lowercase();
                    if contact == "echo@hotmail.com" && session.email.is_some() {
                        session.bot_active = true;
                        output.extend_from_slice(
                            format!("CAL {trid} RINGING {}\r\nJOI echo@hotmail.com Echo%20Bot\r\n", session.room_id.as_deref().unwrap_or("1"))
                                .as_bytes(),
                        );
                    } else if let Some(bot) = if session.email.is_some() { if let Some(bots) = &self.bots { bots.get(&contact).await } else { None } } else { None } {
                        session.bot_email = Some(contact.clone());
                        output.extend_from_slice(format!("CAL {trid} RINGING {}\r\nJOI {} {}\r\n", session.room_id.as_deref().unwrap_or("1"), contact, encode_msnp_name(&configured_bot_name(&bot))).as_bytes());
                    } else if let Some(actual) = if session.email.is_some() && session.room_id.is_some() {self.aim_peer_key(&contact).await} else {None} {
                        let room_id=session.room_id.clone().unwrap();
                        let aim_id=format!("aim:{actual}");
                        let mut rooms=self.rooms.lock().await;
                        if let Some(members)=rooms.get_mut(&room_id) {if !members.iter().any(|m|m.gateway_id==aim_id){members.push(ChatMember{gateway_id:aim_id,email:contact.clone(),nickname:contact.clone()});}}
                        output.extend_from_slice(format!("CAL {trid} RINGING {room_id}\r\nJOI {contact} {}\r\n",encode_msnp_name(&contact)).as_bytes());
                    } else if session.email.is_some() && session.room_id.is_some() {
                        let target = self.presence.lock().await.get(&contact).cloned();
                        if let Some(target_state) = target {
                            let room_id = session.room_id.clone().unwrap_or_default();
                            let ticket = self.new_id(&contact);
                            self.switchboard_tickets.lock().await.insert(
                                ticket.clone(),
                                SwitchboardTicket {
                                    email: contact.clone(),
                                    nickname: target_state.nickname,
                                    room_id: Some(room_id.clone()),
                                    expires: Instant::now() + TOKEN_TTL,
                                },
                            );
                            let inviter = session.email.clone().unwrap_or_default();
                            let inviter_name =
                                session.nickname.clone().unwrap_or_else(|| inviter.clone());
                            self.pending_presence
                                .lock()
                                .await
                                .entry(contact)
                                .or_default()
                                .push(format!(
                                    "RNG {room_id} messenger.hotmail.com:1863 CKI {ticket} {inviter} {}\r\n",
                                    encode_msnp_name(&inviter_name)
                                ));
                            output.extend_from_slice(
                                format!("CAL {trid} RINGING {room_id}\r\n").as_bytes(),
                            );
                        } else {
                            output.extend_from_slice(format!("217 {trid}\r\n").as_bytes());
                        }
                    } else {
                        output.extend_from_slice(format!("217 {trid}\r\n").as_bytes());
                    }
                }
                "MSG" => {
                    let trid = args.first().copied().unwrap_or("0");
                    let ack = args.get(1).copied().unwrap_or("A");
                    let payload_len = args
                        .get(2)
                        .and_then(|len| len.parse::<usize>().ok())
                        .unwrap_or(0);
                    let Some(payload_end) = pos.checked_add(payload_len) else { break; };
                    if payload_len > 1664 || payload_end > body.len() {
                        output.extend_from_slice(format!("NAK {trid}\r\n").as_bytes());
                        break;
                    }
                    let payload = &body[pos..payload_end];
                    pos = payload_end;
                    if body.get(pos..pos + 2) == Some(b"\r\n") {
                        pos += 2;
                    }
                    if !matches!(ack.to_ascii_uppercase().as_str(), "U" | "N" | "A" | "D") {
                        output.extend_from_slice(format!("NAK {trid}\r\n").as_bytes());
                    } else if session.email.is_some() && payload_len <= 1664 {
                        if !matches!(ack.to_ascii_uppercase().as_str(), "U" | "N") {
                            output.extend_from_slice(format!("ACK {trid}\r\n").as_bytes());
                        }
                        let is_typing = String::from_utf8_lossy(payload)
                            .to_ascii_lowercase()
                            .contains("content-type: text/x-msmsgscontrol");
                        if session.bot_active {
                            if !is_typing {
                                let header = format!(
                                    "MSG echo@hotmail.com Echo%20Bot {}\r\n",
                                    payload.len()
                                );
                                output.extend_from_slice(header.as_bytes());
                                output.extend_from_slice(payload);
                            }
                        } else if let (Some(bot), Some(sender), Some(bots)) =
                            (session.bot_email.clone(), session.email.clone(), self.bots.clone())
                        {
                            if let Some(bot_config) = bots.get(&bot).await {
                                let name = configured_bot_name(&bot_config);
                                let mut assemblies = self.avatar_fragments.lock().await;
                                let assembly = assemblies.entry(session.id.clone()).or_default();
                                for frame in crate::msn_avatar::respond(assembly, &bot_config, &sender, &name, payload) {
                                    output.extend_from_slice(&frame);
                                }
                            }
                            if let Some(text) = text_plain_message(payload) {
                                let pending = self.pending_switchboard.clone();
                                let session_id = session.id.clone();
                                let display_name = match bots.get(&bot).await { Some(config) => configured_bot_name(&config), None => bot_name(&bot) };
                                let active = session.active.clone();
                                tokio::spawn(async move {
                                    let reply = match bots.reply_in_messenger_session(&bot, &sender, &text, &session_id, &active).await {
                                        Ok(reply) => reply,
                                        Err(error) => {
                                            if !active.load(Ordering::Acquire) { return; }
                                            tracing::warn!(%error, "Messenger bot generation failed");
                                            crate::bots::UNAVAILABLE_REPLY.to_string()
                                        }
                                    };
                                    // Keep each switchboard message under the legacy 1664 byte limit.
                                    let text = truncate_utf8(&reply, 1450);
                                    let payload = format!("MIME-Version: 1.0\r\nContent-Type: text/plain; charset=UTF-8\r\n\r\n{text}");
                                    let frame = format!("MSG {} {} {}\r\n{}", bot, encode_msnp_name(&display_name), payload.len(), payload);
                                    let mut pending = pending.lock().await;
                                    if active.load(Ordering::Acquire) {
                                        pending.entry(session_id).or_default().push(frame.into_bytes());
                                    }
                                });
                            }
                        } else if let (Some(room_id), Some(sender)) =
                            (session.room_id.as_deref(), session.email.as_deref())
                        {
                            let peers = self
                                .rooms
                                .lock()
                                .await
                                .get(room_id)
                                .cloned()
                                .unwrap_or_default();
                            let nickname = session
                                .nickname
                                .clone()
                                .unwrap_or_else(|| sender.to_string());
                            let mut frame = format!(
                                "MSG {} {} {}\r\n",
                                sender,
                                encode_msnp_name(&nickname),
                                payload.len()
                            )
                            .into_bytes();
                            frame.extend_from_slice(payload);
                            // AIM- and Xfire-originated rooms start with the
                            // local peer; MSN-originated switchboards start
                            // with their MSN user.
                            let msn_initiated = peers.first().is_some_and(|p| !p.gateway_id.starts_with("aim:") && !p.gateway_id.starts_with("xfire:"));
                            for peer in peers {
                                if peer.gateway_id != session.id {
                                    if let Some(text)=text_plain_message(payload) {
                                        if peer.gateway_id.starts_with("aim:") {
                                            if let Some(tx)=self.aim_peers.lock().await.get(peer.gateway_id.strip_prefix("aim:").unwrap_or("")).map(|p|p.tx.clone()) {let _=tx.try_send(AimEvent::Message{from:sender.to_string(),text,msn_initiated});}
                                        } else if peer.gateway_id.starts_with("xfire:") {
                                            if let Some(tx)=self.xfire_peers.lock().await.get(peer.gateway_id.strip_prefix("xfire:").unwrap_or("")).map(|p|p.tx.clone()) {let _=tx.try_send(XfireEvent::Message{from:sender.to_string(),text,});}
                                        } else {self.queue_switchboard(&peer.gateway_id, frame.clone()).await;}
                                    } else {self.queue_switchboard(&peer.gateway_id, frame.clone()).await;}
                                }
                            }
                        }
                    }
                }
                "OUT" => {
                    self.close_switchboard(session).await;
                    output.extend_from_slice(b"OUT\r\n");
                    break;
                }
                _ => {}
            }
        }
        output
    }

    async fn close_notification(&self, session: &mut GatewaySession, mail_store: Option<&MailStore>) {
        if session.closed { return; }
        session.closed = true;
        session.active.store(false, Ordering::Release);
        if !session.authenticated { return; }
        session.authenticated = false;
        if let Some(email) = session.email.take() {
            let email = email.to_ascii_lowercase();
            let was_online = self.presence.lock().await.remove(&email).is_some();
            if was_online && !self.aim_peers.lock().await.contains_key(&email) && !self.xfire_peers.lock().await.contains_key(&email) {
                if let Some(store) = mail_store {
                    let online_users = self.presence.lock().await.keys().cloned().collect::<Vec<_>>();
                    for peer in online_users {
                        if store.messenger_contacts(&peer).await.iter().any(|contact| contact == &email) {
                            self.pending_presence.lock().await.entry(peer).or_default().push(format!("FLN {email}\r\n"));
                        }
                    }
                }
            }
        }
    }

    async fn close_switchboard(&self, session: &mut GatewaySession) {
        self.avatar_fragments.lock().await.remove(&session.id);
        if session.closed { return; }
        session.closed = true;
        session.active.store(false, Ordering::Release);
        if let Some(room_id) = session.room_id.take() {
            let peers = {
                let mut rooms = self.rooms.lock().await;
                if let Some(members) = rooms.get_mut(&room_id) {
                    members.retain(|member| member.gateway_id != session.id);
                    let peers = members.clone();
                    if members.iter().all(|member|member.gateway_id.starts_with("aim:")) { rooms.remove(&room_id); }
                    peers
                } else { Vec::new() }
            };
            for member in peers {
                if !member.gateway_id.starts_with("aim:") {self.queue_switchboard(&member.gateway_id, format!("BYE {}\r\n", session.email.as_deref().unwrap_or("")).into_bytes()).await;}
            }
        }
        self.pending_switchboard.lock().await.remove(&session.id);
        if let Some(bots) = &self.bots { bots.reset_messenger_session(&session.id).await; }
        session.bot_email = None;
        session.bot_active = false;
        session.email = None;
        session.authenticated = false;
    }

    async fn consume_login_token(&self, token: &str) -> Option<(String, String)> {
        let token = token.strip_prefix("t=").unwrap_or(token);
        let mut tokens = self.login_tokens.lock().await;
        tokens.retain(|_, record| record.expires > Instant::now());
        tokens
            .get(token)
            .map(|record| (record.email.clone(), record.nickname.clone()))
    }

    fn new_room_id(&self) -> String {
        NEXT_ID.fetch_add(1, Ordering::Relaxed).to_string()
    }

    fn new_id(&self, salt: &str) -> String {
        let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let digest = sha2::Sha256::digest(format!("{salt}:{nanos}:{seq}").as_bytes());
        hex::encode(&digest[..16])
    }
}

impl Default for MessengerService {
    fn default() -> Self {
        Self::new()
    }
}

fn passport_error(challenge: &str) -> HttpResponse {
    let mut response = HttpResponse::ok("text/plain", Vec::new(), "messenger-passport-login");
    response.status = 401;
    response.reason = "Unauthorized";
    response
        .with_header("WWW-Authenticate", challenge)
        .with_header("Cache-Control", "no-store")
}

fn parse_passport_credentials(header: &str) -> Option<(String, String)> {
    let data = header.strip_prefix("Passport1.4 ")?;
    let mut email = None;
    let mut password = None;
    for pair in data.split(',') {
        let (key, value) = pair.trim().split_once('=')?;
        let decoded = percent_decode_str(value.trim_matches('\''))
            .decode_utf8_lossy()
            .into_owned();
        match key.trim().to_ascii_lowercase().as_str() {
            "sign-in" => email = Some(decoded),
            "pwd" => password = Some(decoded),
            _ => {}
        }
    }
    Some((email?, password?))
}

fn configured_bot_name(bot: &crate::bots::BotConfig) -> String {
    let name = bot.character.as_ref().map(crate::character_cards::name).unwrap_or("").trim();
    if name.is_empty() { bot_name(&bot.email) } else { name.chars().take(48).map(|c| if c.is_control() { ' ' } else { c }).collect() }
}

fn bot_name(email: &str) -> String {
    email.split('@').next().unwrap_or("Bot").chars().take(48).collect()
}

fn text_plain_message(payload: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(payload).ok()?;
    let (headers, body) = text.split_once("\r\n\r\n").or_else(|| text.split_once("\n\n"))?;
    let is_plain = headers.lines().filter_map(|line| line.split_once(':')).any(|(key, value)|
        key.trim().eq_ignore_ascii_case("content-type") && value.trim().to_ascii_lowercase().starts_with("text/plain"));
    if !is_plain || body.trim().is_empty() { return None; }
    Some(body.trim().to_string())
}

fn truncate_utf8(text: &str, max: usize) -> &str {
    if text.len() <= max { return text; }
    let mut end = max;
    while !text.is_char_boundary(end) { end -= 1; }
    &text[..end]
}

fn encode_msnp_name(name: &str) -> String {
    const TOKEN_ESCAPE: &percent_encoding::AsciiSet = &CONTROLS.add(b' ').add(b'%').add(b'@');
    utf8_percent_encode(name, TOKEN_ESCAPE).to_string()
}

fn profile_message(email: &str) -> String {
    let payload = format!(
        "MIME-Version: 1.0\r\nContent-Type: text/x-msmsgsprofile; charset=UTF-8\r\nEmailEnabled: 1\r\nMemberIdHigh: 0\r\nMemberIdLow: 0\r\nlang_preference: 1033\r\npreferredEmail: {email}\r\ncountry: US\r\nFlags: 1027\r\n\r\n"
    );
    format!("MSG Hotmail Hotmail {}\r\n{payload}", payload.len())
}

fn messenger_http_error(status: u16, reason: &'static str) -> HttpResponse {
    let body = format!("{status} {reason}\r\n");
    let mut response = HttpResponse::ok(
        "text/plain; charset=us-ascii",
        body.into_bytes(),
        "messenger-http-gateway-error",
    );
    response.status = status;
    response.reason = reason;
    response.with_header("Cache-Control", "no-store")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http_wire::TargetKind;

    fn test_session(id: &str, server: &str, authenticated: bool) -> GatewaySession {
        GatewaySession {
            id: id.into(), server: server.into(), dialect: 8, gateway_ip: String::new(),
            email: if authenticated { Some("alice@hotmail.com".into()) } else { None },
            nickname: if authenticated { Some("Alice".into()) } else { None },
            authenticated, room_id: None, bot_active: false, bot_email: None,
            active: Arc::new(AtomicBool::new(true)), closed: false, serial: 0, last_seen: Instant::now(),
        }
    }

    #[tokio::test]
    async fn aim_bridge_invites_buffers_and_delivers_both_directions() {
        let dir=std::env::temp_dir().join(format!("retroweb-aim-bridge-{}-{}",std::process::id(),SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        let store=MailStore::new(&dir).unwrap();
        store.register_account("alice",MailProvider::Hotmail,"secret","Alice").await.unwrap();
        store.register_account("bob",MailProvider::Aol,"secret","Bob").await.unwrap();
        let service=MessengerService::new();
        let mut ns=test_session("ns","NS",true);
        service.process_gateway_body(&mut ns,b"CHG 1 NLN 0\r\n","",Some(&store)).await;
        let (generation,mut events)=service.aim_connect("bob@aol.com",&store).await;
        assert!(service.aim_send("bob@aol.com","alice@hotmail.com","one",&store).await);
        assert!(service.aim_send("bob@aol.com","alice@hotmail.com","two",&store).await);
        let rng=String::from_utf8(service.take_pending_presence("alice@hotmail.com").await).unwrap();
        let fields=rng.split_whitespace().collect::<Vec<_>>();assert_eq!(fields[0],"RNG");assert_eq!(fields.len(),7);
        let mut sb=test_session("sb","SB",false);
        let ans=format!("ANS 1 alice@hotmail.com {} {}\r\n",fields[4],fields[1]);
        let reply=String::from_utf8(service.process_gateway_body(&mut sb,ans.as_bytes(),"",Some(&store)).await).unwrap();
        assert!(reply.contains("ANS 1 OK"));assert!(reply.contains("one"));assert!(reply.contains("two"));
        let payload="MIME-Version: 1.0\r\nContent-Type: text/plain; charset=UTF-8\r\n\r\nhello back";
        let frame=format!("MSG 2 A {}\r\n{payload}",payload.len());
        let reply=String::from_utf8(service.process_gateway_body(&mut sb,frame.as_bytes(),"",Some(&store)).await).unwrap();assert!(reply.contains("ACK 2"));
        match events.recv().await.unwrap() {AimEvent::Message{from,text,..}=>{assert_eq!(from,"alice@hotmail.com");assert_eq!(text,"hello back");}}
        service.aim_disconnect("bob@aol.com",generation,&store).await;
        assert!(!service.aim_is_online("bob@aol.com").await);
        let _=std::fs::remove_dir_all(dir);
    }
    #[tokio::test]
    async fn aim_bridge_generation_prevents_old_disconnect_kicking_new_session() {
        let dir=std::env::temp_dir().join(format!("retroweb-aim-gen-{}-{}",std::process::id(),SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        let store=MailStore::new(&dir).unwrap();let service=MessengerService::new();
        let (old,_)=service.aim_connect("bob@aol.com",&store).await;
        let (new,_)=service.aim_connect("bob@aol.com",&store).await;
        service.aim_disconnect("bob@aol.com",old,&store).await;assert!(service.aim_is_online("bob@aol.com").await);
        service.aim_disconnect("bob@aol.com",new,&store).await;assert!(!service.aim_is_online("bob@aol.com").await);
        let _=std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn msnp9_presence_retains_capabilities_and_object_across_peers() {
        let dir = std::env::temp_dir().join(format!("retroweb-presence-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        let store = MailStore::new(&dir).unwrap();
        store.register_account("alice", MailProvider::Hotmail, "secret", "Alice").await.unwrap();
        store.register_account("bob", MailProvider::Hotmail, "secret", "Bob").await.unwrap();
        store.update_messenger_profile("alice@hotmail.com", None, Some("bob@hotmail.com")).await.unwrap();
        store.update_messenger_profile("bob@hotmail.com", None, Some("alice@hotmail.com")).await.unwrap();
        let service = MessengerService::new();
        let mut alice = test_session("alice", "NS", true); alice.dialect = 9;
        let mut bob = test_session("bob", "NS", true); bob.email = Some("bob@hotmail.com".into()); bob.nickname = Some("Bob".into()); bob.dialect = 9;
        service.process_gateway_body(&mut alice, b"CHG 1 NLN 1073791020 %3Cmsnobj%20Creator%3D%22alice%22%2F%3E\r\n", "", Some(&store)).await;
        let response = service.process_gateway_body(&mut bob, b"CHG 2 NLN 7\r\n", "", Some(&store)).await;
        assert!(String::from_utf8_lossy(&response).contains("ILN 2 NLN alice@hotmail.com Alice 1073791020 %3Cmsnobj%20Creator%3D%22alice%22%2F%3E\r\n"));
        assert!(String::from_utf8_lossy(&service.take_pending_presence("alice@hotmail.com").await).contains("NLN NLN bob@hotmail.com Bob 7 %3Cmsnobj%2F%3E\r\n"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn msnp9_groups_roundtrip_and_survive_restart() {
        let dir = std::env::temp_dir().join(format!("retroweb-groups-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        let store = MailStore::new(&dir).unwrap();
        store.register_account("alice", MailProvider::Hotmail, "secret", "Alice").await.unwrap();
        let service = MessengerService::new();
        let mut alice = test_session("alice", "NS", true); alice.dialect = 9;
        let out = service.process_gateway_body(&mut alice, b"ADG 1 Good%20Friends 0\r\nADD 2 FL bob@hotmail.com Bob 1\r\nREG 3 1 Best%20Friends 0\r\n", "", Some(&store)).await;
        let out = String::from_utf8(out).unwrap();
        assert!(out.contains("ADG 1 1 Good%20Friends 1 0\r\n"), "{out}");
        assert_eq!(encode_msnp_name("x\r\nNLN"), "x%0D%0ANLN");
        assert!(out.contains("ADD 2 FL 2 bob@hotmail.com Bob 1\r\n"), "{out}");
        assert!(out.contains("REG 3 3 1 Best%20Friends 0\r\n"), "{out}");
        drop(store);
        let store = MailStore::new(&dir).unwrap();
        let out = service.process_gateway_body(&mut alice, b"SYN 4 0\r\n", "", Some(&store)).await;
        let out = String::from_utf8(out).unwrap();
        assert!(out.contains("LSG 1 Best%20Friends 0\r\n"), "{out}");
        assert!(out.contains("LST bob@hotmail.com Bob 1 1\r\n"), "{out}");
        let out = service.process_gateway_body(&mut alice, b"REM 5 FL bob@hotmail.com 1\r\nRMG 6 1\r\nSYN 7 0\r\nADD 8 FL tom@hotmail.com Tom 99\r\nRMG 9 0\r\n", "", Some(&store)).await;
        let out = String::from_utf8(out).unwrap();
        assert!(out.contains("REM 5 FL")); assert!(out.contains("RMG 6"));
        assert!(out.contains("LST bob@hotmail.com Bob 1 0\r\n"), "{out}");
        assert!(out.contains("224 8\r\n")); assert!(out.contains("230 9\r\n"));
        assert!(!store.messenger_contacts("alice@hotmail.com").await.contains(&"tom@hotmail.com".to_string()));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn username_challenge_is_not_authenticated_or_allowed_to_drain_events() {
        let dir = std::env::temp_dir().join(format!("retroweb-msn-auth-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        let store = MailStore::new(&dir).unwrap();
        let service = MessengerService::new();
        service.pending_presence.lock().await.insert("alice@hotmail.com".into(), vec!["RNG secret\r\n".into()]);
        let open = request("POST", "/gateway/gateway.dll?Action=open&Server=NS", &[], b"VER 1 MSNP8 CVR0\r\nUSR 2 TWN I alice@hotmail.com\r\nSYN 3 0\r\nCHG 4 NLN 0\r\n");
        let result = service.handle_http("gateway.messenger.hotmail.com", &open.raw_target, &open, &store).await.unwrap();
        let text = String::from_utf8(result.body).unwrap();
        assert!(text.contains("USR 2 TWN S"));
        assert!(text.contains("911 3\r\n"));
        assert!(text.contains("911 4\r\n"));
        assert!(!text.contains("RNG secret"));
        assert!(!service.presence.lock().await.contains_key("alice@hotmail.com"));
        assert_eq!(service.take_pending_presence("alice@hotmail.com").await, b"RNG secret\r\n");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn switchboard_does_not_ack_or_echo_truncated_message() {
        let service = MessengerService::new();
        let mut sb = test_session("sb", "SB", true);
        sb.bot_active = true;
        let response = service.process_gateway_body(&mut sb, b"MSG 7 A 10\r\nshort", "", None).await;
        assert_eq!(response, b"NAK 7\r\n");
    }

    #[tokio::test]
    async fn failed_answer_does_not_leave_authenticated_switchboard() {
        let service = MessengerService::new();
        service.switchboard_tickets.lock().await.insert("ticket".into(), SwitchboardTicket {
            email: "alice@hotmail.com".into(), nickname: "Alice".into(),
            room_id: Some("missing".into()), expires: Instant::now() + TOKEN_TTL,
        });
        let mut sb = test_session("sb", "SB", false);
        let response = service.process_gateway_body(&mut sb, b"ANS 1 alice@hotmail.com ticket missing\r\nCAL 2 echo@hotmail.com\r\n", "", None).await;
        assert!(String::from_utf8_lossy(&response).contains("911 1\r\n"));
        assert!(!sb.authenticated);
        assert!(sb.email.is_none());
        assert!(!sb.bot_active);
    }

    #[tokio::test]
    async fn gateway_close_clears_notification_presence_and_notifies_contacts() {
        let dir = std::env::temp_dir().join(format!("retroweb-msn-close-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        let store = MailStore::new(&dir).unwrap();
        store.register_account("bob", MailProvider::Hotmail, "secret", "Bob").await.unwrap();
        store.update_messenger_profile("bob@hotmail.com", None, Some("alice@hotmail.com")).await.unwrap();
        let service = MessengerService::new();
        service.presence.lock().await.insert("alice@hotmail.com".into(), PresenceState { status: "NLN".into(), nickname: "Alice".into(), capabilities: "0".into(), msn_object: None, dialect: 9 });
        service.presence.lock().await.insert("bob@hotmail.com".into(), PresenceState { status: "NLN".into(), nickname: "Bob".into(), capabilities: "0".into(), msn_object: None, dialect: 8 });
        service.sessions.lock().await.insert("sid".into(), test_session("sid", "NS", true));
        let req = request("POST", "/gateway/gateway.dll?Action=close&SessionID=sid", &[], b"");
        let response = service.handle_http("gateway.messenger.hotmail.com", &req.raw_target, &req, &store).await.unwrap();
        assert!(response.extra_headers.iter().any(|(k,v)| k == "X-MSN-Messenger" && v.contains("Session=close")));
        assert!(!service.sessions.lock().await.contains_key("sid"));
        assert!(!service.presence.lock().await.contains_key("alice@hotmail.com"));
        assert_eq!(service.take_pending_presence("bob@hotmail.com").await, b"FLN alice@hotmail.com\r\n");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn native_switchboard_chatbot_uses_llm_and_returns_async_message() {
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
        use tokio::net::{TcpListener, TcpStream};
        let dir = std::env::temp_dir().join(format!("retroweb-bot-msn-{}-{}", std::process::id(), SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()));
        std::fs::create_dir_all(&dir).unwrap();
        let (url, mut requests) = crate::bots::tests::mock_server().await;
        let bots = crate::bots::BotService::new(&dir).unwrap();
        bots.upsert(crate::bots::BotConfig { api_key: String::new(), clear_api_key: false, sampling: Default::default(), email: "bot@hotmail.com".into(), url, model: String::new(), character: None, avatar_png: None }).await.unwrap();
        let store = MailStore::new_with_bots(&dir, Some(bots.clone())).unwrap();
        store.register_account("alice", MailProvider::Hotmail, "secret", "Alice").await.unwrap();
        let service = Arc::new(MessengerService::with_bots(bots, &dir));
        let mut ns = GatewaySession { id: "ns".into(), server: "NS".into(), dialect: 9, gateway_ip: String::new(), email: Some("alice@hotmail.com".into()), nickname: Some("Alice".into()), authenticated: true, room_id: None, bot_active: false, bot_email: None, active: Arc::new(AtomicBool::new(true)), closed: false, serial: 0, last_seen: Instant::now() };
        let add = service.process_gateway_body(&mut ns, b"ADD 1 FL bot@hotmail.com Bot\r\n", "", Some(&store)).await;
        assert!(String::from_utf8_lossy(&add).contains("NLN NLN bot@hotmail.com"));
        let xfr = service.process_gateway_body(&mut ns, b"XFR 2 SB\r\n", "", Some(&store)).await;
        let xfr = String::from_utf8(xfr).unwrap();
        let ticket = xfr.split_whitespace().last().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = service.clone();
        let server_store = store.clone();
        tokio::spawn(async move { let (socket, _) = listener.accept().await.unwrap(); let _ = server.handle_native_connection(socket, &server_store).await; });
        let mut sb = BufReader::new(TcpStream::connect(addr).await.unwrap());
        sb.get_mut().write_all(format!("USR 1 alice@hotmail.com {ticket}\r\nCAL 2 bot@hotmail.com\r\n").as_bytes()).await.unwrap();
        for prefix in ["USR 1 OK", "CAL 2 RINGING", "JOI bot@hotmail.com"] {
            let mut line = String::new();
            tokio::time::timeout(Duration::from_secs(5), sb.read_line(&mut line)).await.unwrap().unwrap();
            assert!(line.starts_with(prefix), "{line}");
        }
        let payload = "MIME-Version: 1.0\r\nContent-Type: text/plain; charset=UTF-8\r\n\r\nHi bot";
        sb.get_mut().write_all(format!("MSG 3 A {}\r\n{payload}", payload.len()).as_bytes()).await.unwrap();
        let mut ack = String::new();
        tokio::time::timeout(Duration::from_secs(5), sb.read_line(&mut ack)).await.unwrap().unwrap();
        assert_eq!(ack, "ACK 3\r\n");
        let request = tokio::time::timeout(Duration::from_secs(5), requests.recv()).await.unwrap().unwrap();
        assert_eq!(request["messages"][0]["role"], "system");
        assert_eq!(request["messages"][1]["content"], "Hi bot");
        assert!(request.get("model").is_none());
        let mut head = String::new();
        tokio::time::timeout(Duration::from_secs(5), sb.read_line(&mut head)).await.unwrap().unwrap();
        assert!(head.starts_with("MSG bot@hotmail.com"), "{head}");
        let len = head.split_whitespace().last().unwrap().parse::<usize>().unwrap();
        let mut received = vec![0; len]; sb.read_exact(&mut received).await.unwrap();
        assert!(String::from_utf8(received).unwrap().contains("Hello from the bot!"));
        drop(sb);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn parses_passport14_credentials() {
        let (email, password) = parse_passport_credentials(
            "Passport1.4 OrgVerb=GET,OrgURL=http%3A%2F%2Fmessenger%2Emsn%2Ecom,sign-in=alice%40hotmail.com,pwd=hello%2Cworld",
        )
        .unwrap();
        assert_eq!(email, "alice@hotmail.com");
        assert_eq!(password, "hello,world");
    }

    #[tokio::test]
    async fn msn_6_negotiates_msnp9_and_returns_client_version() {
        let service = MessengerService::new();
        let mut session = GatewaySession {
            id: String::new(),
            server: "NS".into(),
            dialect: 0,
            gateway_ip: String::new(),
            email: None,
            nickname: None,
            authenticated: false, room_id: None,
            bot_active: false,
            bot_email: None,
            active: Arc::new(AtomicBool::new(true)),
            closed: false,
            serial: 0,
            last_seen: Instant::now(),
        };
        let negotiated = service
            .process_gateway_body(&mut session, b"VER 1 MSNP9 MSNP8 CVR0\r\n", "", None)
            .await;
        assert_eq!(String::from_utf8(negotiated).unwrap(), "VER 1 MSNP9\r\n");
        assert_eq!(session.dialect, 9);
        let cvr = service
            .process_gateway_body(
                &mut session,
                b"CVR 2 0x0409 win 5.1 i386 MSNMSGR 6.0.0602 MSMSGS alice@hotmail.com\r\n",
                "",
                None,
            )
            .await;
        assert!(String::from_utf8(cvr)
            .unwrap()
            .contains("CVR 2 6.0.0602 6.0.0602"));
    }

    #[tokio::test]
    async fn msnp9_switchboard_uses_matching_dialect_ticket() {
        let service = MessengerService::new();
        let mut ns = GatewaySession {
            id: String::new(),
            server: "NS".into(),
            dialect: 9,
            gateway_ip: String::new(),
            email: Some("alice@hotmail.com".into()),
            nickname: Some("Alice".into()),
            authenticated: true, room_id: None,
            bot_active: false,
            bot_email: None,
            active: Arc::new(AtomicBool::new(true)),
            closed: false,
            serial: 0,
            last_seen: Instant::now(),
        };
        let xfr = service
            .process_gateway_body(&mut ns, b"XFR 4 SB\r\n", "", None)
            .await;
        let ticket = String::from_utf8(xfr)
            .unwrap()
            .split_whitespace()
            .last()
            .unwrap()
            .to_string();
        let mut sb = GatewaySession {
            id: String::new(),
            server: "SB".into(),
            dialect: 0,
            gateway_ip: String::new(),
            email: None,
            nickname: None,
            authenticated: false, room_id: None,
            bot_active: false,
            bot_email: None,
            active: Arc::new(AtomicBool::new(true)),
            closed: false,
            serial: 0,
            last_seen: Instant::now(),
        };
        let auth = service
            .process_gateway_body(
                &mut sb,
                format!("VER 1 MSNP9 CVR0\r\nUSR 2 alice@hotmail.com {ticket}\r\n").as_bytes(),
                "",
                None,
            )
            .await;
        let auth = String::from_utf8(auth).unwrap();
        assert!(auth.contains("VER 1 MSNP9"));
        assert!(auth.contains("USR 2 OK alice@hotmail.com Alice"));
        assert_eq!(sb.dialect, 9);
    }

    #[tokio::test]
    async fn echo_bot_switchboard_auth_cal_and_message_round_trip() {
        let service = MessengerService::new();
        let mut ns = GatewaySession {
            id: String::new(),
            server: "NS".into(),
            dialect: 8,
            gateway_ip: String::new(),
            email: Some("alice@hotmail.com".into()),
            nickname: Some("Alice".into()),
            authenticated: true, room_id: None,
            bot_active: false,
            bot_email: None,
            active: Arc::new(AtomicBool::new(true)),
            closed: false,
            serial: 1,
            last_seen: Instant::now(),
        };
        let xfr = service
            .process_gateway_body(&mut ns, b"XFR 4 SB\r\n", "", None)
            .await;
        let xfr = String::from_utf8(xfr).unwrap();
        let ticket = xfr.split_whitespace().last().unwrap().to_string();
        let mut sb = GatewaySession {
            id: String::new(),
            server: "SB".into(),
            dialect: 8,
            gateway_ip: String::new(),
            email: None,
            nickname: None,
            authenticated: false, room_id: None,
            bot_active: false,
            bot_email: None,
            active: Arc::new(AtomicBool::new(true)),
            closed: false,
            serial: 0,
            last_seen: Instant::now(),
        };
        let mut input =
            format!("USR 1 alice@hotmail.com {ticket}\r\nCAL 2 echo@hotmail.com\r\n").into_bytes();
        let payload = b"MIME-Version: 1.0\r\nContent-Type: text/plain; charset=UTF-8\r\n\r\nHi";
        input.extend_from_slice(format!("MSG 3 A {}\r\n", payload.len()).as_bytes());
        input.extend_from_slice(payload);
        input.extend_from_slice(b"\r\n");
        let response = service
            .process_gateway_body(&mut sb, &input, "", None)
            .await;
        let response = String::from_utf8(response).unwrap();
        assert!(response.contains("USR 1 OK alice@hotmail.com Alice"));
        assert!(response.contains("JOI echo@hotmail.com Echo%20Bot"));
        assert!(response.contains("MSG echo@hotmail.com Echo%20Bot"));
        assert!(response.ends_with("Hi"));
        let typing_payload = b"MIME-Version: 1.0\r\nContent-Type: text/x-msmsgscontrol\r\nTypingUser: alice@hotmail.com\r\n\r\n\r\n";
        let mut typing = format!("MSG 4 U {}\r\n", typing_payload.len()).into_bytes();
        typing.extend_from_slice(typing_payload);
        typing.extend_from_slice(b"\r\n");
        let typing_reply = service
            .process_gateway_body(&mut sb, &typing, "", None)
            .await;
        assert!(!String::from_utf8_lossy(&typing_reply).contains("MSG echo@hotmail.com"));
    }

    #[tokio::test]
    async fn two_local_accounts_exchange_switchboard_messages() {
        let service = MessengerService::new();
        service
            .presence
            .lock()
            .await
            .insert("alice@hotmail.com".into(), PresenceState { status: "NLN".into(), nickname: "Alice".into(), capabilities: "0".into(), msn_object: None, dialect: 9 });
        service
            .presence
            .lock()
            .await
            .insert("bob@hotmail.com".into(), PresenceState { status: "NLN".into(), nickname: "Bob".into(), capabilities: "0".into(), msn_object: None, dialect: 8 });

        let mut ns_alice = GatewaySession {
            id: "ns-alice".into(),
            server: "NS".into(),
            dialect: 9,
            gateway_ip: String::new(),
            email: Some("alice@hotmail.com".into()),
            nickname: Some("Alice".into()),
            authenticated: true, room_id: None,
            bot_active: false,
            bot_email: None,
            active: Arc::new(AtomicBool::new(true)),
            closed: false,
            serial: 1,
            last_seen: Instant::now(),
        };
        let xfr = service
            .process_gateway_body(&mut ns_alice, b"XFR 1 SB\r\n", "", None)
            .await;
        let xfr = String::from_utf8(xfr).unwrap();
        let alice_ticket = xfr.split_whitespace().last().unwrap().to_string();

        let mut sb_alice = GatewaySession {
            id: "sb-alice".into(),
            server: "SB".into(),
            dialect: 9,
            gateway_ip: String::new(),
            email: None,
            nickname: None,
            authenticated: false, room_id: None,
            bot_active: false,
            bot_email: None,
            active: Arc::new(AtomicBool::new(true)),
            closed: false,
            serial: 0,
            last_seen: Instant::now(),
        };
        let cal_reply = service
            .process_gateway_body(
                &mut sb_alice,
                format!("USR 1 alice@hotmail.com {alice_ticket}\r\nCAL 2 bob@hotmail.com\r\n")
                    .as_bytes(),
                "",
                None,
            )
            .await;
        let cal_reply = String::from_utf8(cal_reply).unwrap();
        assert!(cal_reply.contains("USR 1 OK alice@hotmail.com Alice"));
        assert!(cal_reply.contains("CAL 2 RINGING "));

        let rng =
            String::from_utf8(service.take_pending_presence("bob@hotmail.com").await).unwrap();
        let rng_parts = rng.split_whitespace().collect::<Vec<_>>();
        assert_eq!(rng_parts[0], "RNG");
        let room_id = rng_parts[1];
        let bob_ticket = rng_parts[4];
        assert_eq!(rng_parts[5], "alice@hotmail.com");

        let mut sb_bob = GatewaySession {
            id: "sb-bob".into(),
            server: "SB".into(),
            dialect: 8,
            gateway_ip: String::new(),
            email: None,
            nickname: None,
            authenticated: false, room_id: None,
            bot_active: false,
            bot_email: None,
            active: Arc::new(AtomicBool::new(true)),
            closed: false,
            serial: 0,
            last_seen: Instant::now(),
        };
        let ans_reply = service
            .process_gateway_body(
                &mut sb_bob,
                format!("VER 1 MSNP8 CVR0\r\nANS 2 bob@hotmail.com {bob_ticket} {room_id}\r\n")
                    .as_bytes(),
                "",
                None,
            )
            .await;
        let ans_reply = String::from_utf8(ans_reply).unwrap();
        assert!(ans_reply.contains("IRO 2 1 1 alice@hotmail.com Alice"));
        assert!(ans_reply.contains("ANS 2 OK"));

        let alice_joi =
            String::from_utf8(service.take_pending_switchboard("sb-alice").await).unwrap();
        assert!(alice_joi.contains("JOI bob@hotmail.com Bob"));

        let payload =
            b"MIME-Version: 1.0\r\nContent-Type: text/plain; charset=UTF-8\r\n\r\nHello Bob";
        let mut msg_from_alice = format!("MSG 3 A {}\r\n", payload.len()).into_bytes();
        msg_from_alice.extend_from_slice(payload);
        let alice_ack = service
            .process_gateway_body(&mut sb_alice, &msg_from_alice, "", None)
            .await;
        assert_eq!(String::from_utf8(alice_ack).unwrap(), "ACK 3\r\n");

        let bob_recv = String::from_utf8(service.take_pending_switchboard("sb-bob").await).unwrap();
        assert!(bob_recv.starts_with(&format!(
            "MSG alice@hotmail.com Alice {}\r\n",
            payload.len()
        )));
        assert!(bob_recv.ends_with("Hello Bob"));
        let binary = b"MIME-Version: 1.0\r\nContent-Type: application/x-msnmsgrp2p\r\n\r\n\0\xff\x01\r\n\xfe\x00";
        let mut dmsg = format!("MSG 4 D {}\r\n", binary.len()).into_bytes();
        dmsg.extend_from_slice(binary);
        let ack = service.process_gateway_body(&mut sb_alice, &dmsg, "", None).await;
        assert_eq!(ack, b"ACK 4\r\n");
        let mut expected = format!("MSG alice@hotmail.com Alice {}\r\n", binary.len()).into_bytes();
        expected.extend_from_slice(binary);
        assert_eq!(service.take_pending_switchboard("sb-bob").await, expected);
        service.close_switchboard(&mut sb_alice).await;
        assert_eq!(service.take_pending_switchboard("sb-bob").await, b"BYE alice@hotmail.com\r\n");
        assert_eq!(service.rooms.lock().await.get(room_id).unwrap().len(), 1);
        service.close_switchboard(&mut sb_alice).await;
        assert!(service.take_pending_switchboard("sb-bob").await.is_empty());
        service.close_switchboard(&mut sb_bob).await;
        assert!(service.rooms.lock().await.get(room_id).is_none());
    }

    #[tokio::test]
    async fn nickname_and_echo_contact_commands_are_supported() {
        let service = MessengerService::new();
        let mut session = GatewaySession {
            id: String::new(),
            server: "NS".into(),
            dialect: 8,
            gateway_ip: String::new(),
            email: Some("alice@hotmail.com".into()),
            nickname: None,
            authenticated: true, room_id: None,
            bot_active: false,
            bot_email: None,
            active: Arc::new(AtomicBool::new(true)),
            closed: false,
            serial: 1,
            last_seen: Instant::now(),
        };
        let response = service
            .process_gateway_body(
                &mut session,
                b"PRP 7 MFN Alice%20Example\r\nREA 9 alice@hotmail.com New%20Alias\r\nADD 10 FL echo@hotmail.com Echo%20Bot\r\n",
                "",
                None,
            )
            .await;
        let response = String::from_utf8(response).unwrap();
        assert!(response.contains("ACK 7 PRP"));
        assert!(response.contains("REA 9 2 alice@hotmail.com New%20Alias"));
        assert!(response.contains("ADD 10 FL 3 echo@hotmail.com Echo%20Bot"));
        assert!(response.contains("NLN NLN echo@hotmail.com Echo%20Bot"));
        assert_eq!(
            service
                .nicknames
                .lock()
                .await
                .get("alice@hotmail.com")
                .unwrap(),
            "New Alias"
        );
    }

    #[test]
    fn profile_message_lengths_are_utf8_byte_counts() {
        let msg = profile_message("user@hotmail.com");
        let (head, body) = msg.split_once("\r\n").unwrap();
        let declared: usize = head.split_whitespace().last().unwrap().parse().unwrap();
        assert_eq!(declared, body.as_bytes().len());
    }

    fn request(method: &str, target: &str, headers: &[(&str, &str)], body: &[u8]) -> ParsedRequest {
        ParsedRequest {
            method: method.to_string(),
            raw_target: target.to_string(),
            version: "HTTP/1.1".to_string(),
            headers: headers
                .iter()
                .map(|(key, value)| (key.to_ascii_lowercase(), value.to_string()))
                .collect(),
            body: body.to_vec(),
            target: TargetKind::Origin {
                path_and_query: target.to_string(),
            },
        }
    }

    #[tokio::test]
    async fn two_local_messenger_accounts_see_each_others_presence() {
        let dir = std::env::temp_dir().join(format!(
            "retroweb-msn-presence-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let store = MailStore::new(&dir).unwrap();
        store
            .register_account("henk", MailProvider::Hotmail, "secret", "Henk")
            .await
            .unwrap();
        store
            .register_account("alice", MailProvider::Hotmail, "secret", "Alice")
            .await
            .unwrap();
        store
            .update_messenger_profile("henk@hotmail.com", None, Some("alice@hotmail.com"))
            .await
            .unwrap();
        store
            .update_messenger_profile("alice@hotmail.com", None, Some("henk@hotmail.com"))
            .await
            .unwrap();
        let service = MessengerService::new();
        let mut henk = GatewaySession {
            id: String::new(),
            server: "NS".into(),
            dialect: 8,
            gateway_ip: String::new(),
            email: Some("henk@hotmail.com".into()),
            nickname: Some("Henk".into()),
            authenticated: true, room_id: None,
            bot_active: false,
            bot_email: None,
            active: Arc::new(AtomicBool::new(true)),
            closed: false,
            serial: 0,
            last_seen: Instant::now(),
        };
        let mut alice = GatewaySession {
            id: String::new(),
            server: "NS".into(),
            dialect: 8,
            gateway_ip: String::new(),
            email: Some("alice@hotmail.com".into()),
            nickname: Some("Alice".into()),
            authenticated: true, room_id: None,
            bot_active: false,
            bot_email: None,
            active: Arc::new(AtomicBool::new(true)),
            closed: false,
            serial: 0,
            last_seen: Instant::now(),
        };
        let henk_online = service
            .process_gateway_body(&mut henk, b"CHG 4 NLN 0\r\n", "", Some(&store))
            .await;
        assert!(!String::from_utf8_lossy(&henk_online).contains("ILN"));
        let alice_online = service
            .process_gateway_body(&mut alice, b"CHG 5 NLN 0\r\n", "", Some(&store))
            .await;
        assert!(
            String::from_utf8_lossy(&alice_online).contains("ILN 5 NLN henk@hotmail.com Henk 0")
        );
        let pending =
            String::from_utf8(service.take_pending_presence("henk@hotmail.com").await).unwrap();
        assert!(pending.contains("NLN NLN alice@hotmail.com Alice 0"));
        let _ = tokio::fs::remove_dir_all(dir).await;
    }

    #[tokio::test]
    async fn messenger_profile_and_contacts_survive_mail_store_restart() {
        let dir = std::env::temp_dir().join(format!(
            "retroweb-msn-persist-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let store = MailStore::new(&dir).unwrap();
        store
            .register_account("alice", MailProvider::Hotmail, "secret", "Alice")
            .await
            .unwrap();
        let service = MessengerService::new();
        let mut session = GatewaySession {
            id: String::new(),
            server: "NS".into(),
            dialect: 8,
            gateway_ip: String::new(),
            email: Some("alice@hotmail.com".into()),
            nickname: Some("Alice".into()),
            authenticated: true, room_id: None,
            bot_active: false,
            bot_email: None,
            active: Arc::new(AtomicBool::new(true)),
            closed: false,
            serial: 1,
            last_seen: Instant::now(),
        };
        service
            .process_gateway_body(
                &mut session,
                b"REA 1 alice@hotmail.com Alice%20In%20Retro\r\nADD 2 FL echo@hotmail.com Echo%20Bot\r\nADD 3 FL bob@hotmail.com Bob%20B\r\nREA 4 bob@hotmail.com Bobby\r\n",
                "",
                Some(&store),
            )
            .await;
        drop(store);
        let reopened = MailStore::new(&dir).unwrap();
        assert_eq!(
            reopened
                .authenticate("alice@hotmail.com", "secret", Some(MailProvider::Hotmail))
                .await
                .unwrap()
                .full_name,
            "Alice In Retro"
        );
        assert_eq!(
            reopened.messenger_contacts("alice@hotmail.com").await,
            vec!["echo@hotmail.com", "bob@hotmail.com"]
        );
        assert_eq!(
            reopened
                .messenger_contact_name("alice@hotmail.com", "bob@hotmail.com")
                .await
                .as_deref(),
            Some("Bobby")
        );
        let mut new_login = GatewaySession {
            id: String::new(),
            server: "NS".into(),
            dialect: 8,
            gateway_ip: String::new(),
            email: Some("alice@hotmail.com".into()),
            nickname: Some("Alice In Retro".into()),
            authenticated: true, room_id: None,
            bot_active: false,
            bot_email: None,
            active: Arc::new(AtomicBool::new(true)),
            closed: false,
            serial: 0,
            last_seen: Instant::now(),
        };
        let sync = service
            .process_gateway_body(&mut new_login, b"SYN 3 0\r\n", "", Some(&reopened))
            .await;
        let sync = String::from_utf8(sync).unwrap();
        assert!(sync.contains("SYN 3 1 2 1"));
        assert!(sync.contains("LST echo@hotmail.com Echo%20Bot 1 0"));
        assert!(sync.contains("LST bob@hotmail.com Bobby 1 0"));
        assert!(!sync.contains("LST 3 FL"));
        let presence = service
            .process_gateway_body(&mut new_login, b"CHG 4 NLN 0\r\n", "", Some(&reopened))
            .await;
        let presence = String::from_utf8(presence).unwrap();
        assert!(presence.contains("ILN 4 NLN echo@hotmail.com Echo%20Bot 0"));
        let _ = tokio::fs::remove_dir_all(dir).await;
    }

    #[tokio::test]
    async fn stock_http_gateway_passport_login_uses_local_hotmail_credentials() {
        let dir = std::env::temp_dir().join(format!(
            "retroweb-msn-test-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mail = MailStore::new(&dir).unwrap();
        mail.register_account("alice", MailProvider::Hotmail, "secret", "Alice Example")
            .await
            .unwrap();
        let messenger = MessengerService::new();

        let open_req = request(
            "POST",
            "/gateway/gateway.dll?Action=open&Server=NS&IP=messenger.hotmail.com",
            &[],
            b"VER 1 MSNP8 CVR0\r\n",
        );
        let opened = messenger
            .handle_http(
                "gateway.messenger.hotmail.com",
                &open_req.raw_target,
                &open_req,
                &mail,
            )
            .await
            .unwrap();
        assert!(String::from_utf8_lossy(&opened.body).contains("VER 1 MSNP8 CVR0"));
        let session_header = opened
            .extra_headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case("X-MSN-Messenger"))
            .unwrap()
            .1
            .clone();
        let session_id = session_header
            .split(';')
            .next()
            .unwrap()
            .trim_start_matches("SessionID=")
            .to_string();

        let nexus_req = request("GET", "/rdr/pprdr.asp", &[], b"");
        let nexus = messenger
            .handle_http(
                "nexus.passport.com",
                &nexus_req.raw_target,
                &nexus_req,
                &mail,
            )
            .await
            .unwrap();
        assert!(nexus.extra_headers.iter().any(|(key, value)| {
            key.eq_ignore_ascii_case("PassportURLs")
                && value.contains("DALogin=https://login.passport.com/login")
        }));

        let auth_req = request(
            "GET",
            "/login",
            &[(
                "Authorization",
                "Passport1.4 sign-in=alice%40hotmail.com,pwd=secret",
            )],
            b"",
        );
        let auth_response = messenger
            .handle_http("login.passport.com", "/login", &auth_req, &mail)
            .await
            .unwrap();
        let auth_info = auth_response
            .extra_headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case("Authentication-Info"))
            .unwrap()
            .1
            .clone();
        let ticket = auth_info
            .split("from-PP='")
            .nth(1)
            .unwrap()
            .trim_end_matches('\'')
            .to_string();

        let cvr_req = request(
            "POST",
            &format!("/gateway/gateway.dll?SessionID={session_id}"),
            &[],
            b"CVR 2 0x0409 win 5.1 i386 XMSMSGS 4.7.3001 MSMSGS alice@hotmail.com\r\nUSR 3 TWN I alice@hotmail.com\r\n",
        );
        let cvr_response = messenger
            .handle_http(
                "gateway.messenger.hotmail.com",
                &cvr_req.raw_target,
                &cvr_req,
                &mail,
            )
            .await
            .unwrap();
        assert!(String::from_utf8_lossy(&cvr_response.body).contains("CVR 2 4.7.3001"));
        assert!(String::from_utf8_lossy(&cvr_response.body).contains("USR 3 TWN S"));

        let final_req = request(
            "POST",
            &format!("/gateway/gateway.dll?SessionID={session_id}"),
            &[],
            format!("USR 4 TWN S {ticket}\r\n").as_bytes(),
        );
        let final_response = messenger
            .handle_http(
                "gateway.messenger.hotmail.com",
                &final_req.raw_target,
                &final_req,
                &mail,
            )
            .await
            .unwrap();
        let final_text = String::from_utf8_lossy(&final_response.body);
        assert!(final_text.contains("USR 4 OK alice@hotmail.com"));
        assert!(final_text.contains("text/x-msmsgsprofile"));
        let _ = tokio::fs::remove_dir_all(dir).await;
    }
}
