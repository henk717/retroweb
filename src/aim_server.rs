//! Experimental OSCAR listener for the RetroWeb Messenger bridge.
//! Loopback and routed PPP are enabled by default. AIM is an unencrypted
//! legacy protocol; use an isolated network and AIM-only passwords.
use crate::{
    aim_chat::{self, ChatOut},
    aim_identity::AimNames,
    aim_wire::{encode_tlv, parse_tlvs, Flap, Snac, Tlv},
    config::AppState,
    messenger::AimEvent,
};
use anyhow::{bail, Context, Result};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    io,
    net::SocketAddr,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{tcp::OwnedWriteHalf, TcpListener, TcpStream},
    sync::{mpsc, Mutex},
};

struct Server {
    state: Arc<AppState>,
    names: Mutex<AimNames>,
    cookies: Mutex<HashMap<String, (String, Instant)>>,
    feedbag: Mutex<BTreeMap<String, Vec<Vec<u8>>>>,
    /// Chat rooms and their members (OSCAR food groups 0x0d and 0x0e).
    chat: Mutex<aim_chat::Rooms>,
    /// Connected clients that can receive chat pushes, keyed by screen name.
    chat_senders: Mutex<HashMap<String, mpsc::Sender<ChatOut>>>,
    data: PathBuf,
    advertised: Option<String>,
}
impl Server {
    fn new(state: Arc<AppState>, advertised: Option<String>) -> Result<Arc<Self>> {
        let data = state.data_dir.clone();
        let names = AimNames::open(&data).context("AIM identity file")?;
        let feedbag = match std::fs::read(data.join("aim-buddies.json")) {
            Ok(b) if b.len() <= 2_000_000 => {
                serde_json::from_slice(&b).context("invalid AIM buddy data")?
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => BTreeMap::new(),
            Ok(_) => bail!("AIM buddy data too large"),
            Err(e) => return Err(e.into()),
        };
        Ok(Arc::new(Self {
            state,
            names: Mutex::new(names),
            cookies: Mutex::new(HashMap::new()),
            feedbag: Mutex::new(feedbag),
            chat: Mutex::new(aim_chat::Rooms::default()),
            chat_senders: Mutex::new(HashMap::new()),
            data,
            advertised,
        }))
    }
    async fn refresh(&self) -> Result<()> {
        let mut all = self.state.mail_store.aim_account_emails().await;
        let bots = self.state.bots.list().await;
        for bot in &bots {
            if all.iter().any(|e| e.eq_ignore_ascii_case(&bot.email)) {
                bail!("AIM identity is both a user and a bot: {}", bot.email)
            }
        }
        if all
            .iter()
            .any(|e| e.eq_ignore_ascii_case("echo@hotmail.com"))
        {
            bail!("AIM echo identity conflicts with an account")
        }
        all.extend(bots.into_iter().map(|b| b.email));
        all.push("echo@hotmail.com".into());
        self.names
            .lock()
            .await
            .reconcile(all.iter().map(String::as_str))
            .context("AIM identity reconcile")
    }
    async fn email(&self, name: &str) -> Option<String> {
        let email = self.names.lock().await.email(name).map(str::to_owned)?;
        // Retain allocations after deletion, but do not let retired identities
        // authenticate or receive messages using their old verifier.
        if email == "echo@hotmail.com"
            || self
                .state
                .mail_store
                .aim_account_emails()
                .await
                .contains(&email)
            || self.state.bots.get(&email).await.is_some()
        {
            Some(email)
        } else {
            None
        }
    }
    async fn screen(&self, email: &str) -> Option<String> {
        self.names
            .lock()
            .await
            .screen_name(email)
            .map(str::to_owned)
    }
    async fn sender_name(&self, email: &str) -> Option<String> {
        self.names.lock().await.display_name(email)
    }
    async fn online(&self, email: &str) -> bool {
        email == "echo@hotmail.com"
            || self.state.bots.get(email).await.is_some()
            || self.state.messenger.aim_is_online(email).await
    }
    async fn cookie(&self, email: &str) -> Result<String> {
        let key = crate::aim_auth::challenge()?;
        let mut c = self.cookies.lock().await;
        c.retain(|_, (_, t)| *t > Instant::now());
        if c.len() > 1024 {
            bail!("too many outstanding AIM logins")
        };
        c.insert(
            key.clone(),
            (email.to_owned(), Instant::now() + Duration::from_secs(60)),
        );
        Ok(key)
    }
    async fn take_cookie(&self, key: &str) -> Option<String> {
        let mut c = self.cookies.lock().await;
        c.remove(key)
            .filter(|(_, t)| *t > Instant::now())
            .map(|(e, _)| e)
    }
    async fn save_ssi(&self, email: &str, kind: u16, data: &[u8]) -> Result<usize> {
        let entries = parse_items(data)?;
        if entries.len() > 100 {
            bail!("too many buddy changes")
        }
        let mut all = self.feedbag.lock().await;
        let mut next = all.clone();
        let list = next.entry(email.to_owned()).or_default();
        for item in &entries {
            let (_, group, id, class) = item_fields(item)?;
            if matches!(class, 2 | 3 | 4) {
                bail!("AIM privacy controls are not supported")
            }
            if kind == 8 || kind == 9 {
                list.retain(|old| {
                    item_fields(old).map_or(true, |(_, g, i, _)| g != group || i != id)
                });
                list.push(item.clone());
            } else {
                list.retain(|old| {
                    item_fields(old).map_or(true, |(_, g, i, _)| g != group || i != id)
                });
            }
        }
        if list.len() > 500 {
            bail!("too many buddy entries")
        };
        let json = serde_json::to_vec(&next)?;
        if json.len() > 2_000_000 {
            bail!("buddy store full")
        }
        let tmp = self.data.join("aim-buddies.json.tmp");
        tokio::fs::write(&tmp, json).await?;
        tokio::fs::rename(tmp, self.data.join("aim-buddies.json")).await?;
        *all = next;
        Ok(entries.len())
    }
    /// Apply the contacts-side of an SSI edit to the shared Messenger/Xfire
    /// contact list: AIM buddy adds and modifications mirror into it, AIM
    /// buddy deletes remove from it. Bots and the echo bot are contacts too,
    /// exactly like in the MSN bridge. Names that do not resolve to an
    /// identity cannot be contacts and are skipped.
    async fn sync_shared_from_edit(&self, email: &str, kind: u16, data: &[u8]) {
        for item in parse_items(data).unwrap_or_default() {
            if let Ok((name, _, _, 0)) = item_fields(&item) {
                let Some(target) = self.names.lock().await.email(&name).map(str::to_owned) else {
                    tracing::debug!(%name, "AIM buddy does not resolve to an identity; not mirrored");
                    continue;
                };
                if kind == 10 {
                    let _ = self.state.mail_store.remove_messenger_contact(email, &target).await;
                } else {
                    let _ = self.state.mail_store.update_messenger_profile(email, None, Some(&target)).await;
                }
            }
        }
    }
    /// Bring the AIM buddy list (SSI class 0 items) for `email` into line
    /// with the shared Messenger/Xfire contact list. The shared list is the
    /// master and AIM is a live mirror: contacts missing from the feedbag get
    /// a minimal fabricated buddy item in the default group (gid 0, the
    /// shape a client-sent add uses), and buddy items whose identity is no
    /// longer in the shared list are dropped. Groups, the master group item
    /// and other SSI classes are left untouched.
    async fn reconcile_with_mail_store(&self, email: &str) -> Result<()> {
        // Phase A (migration/mirror): fold buddies created before the mirror
        // existed — or restored from a backup — into the shared contact list.
        {
            let items = {
                let all = self.feedbag.lock().await;
                all.get(email)
                    .or_else(|| all.get(&email.to_ascii_lowercase()))
                    .cloned()
                    .unwrap_or_default()
            };
            let names = self.names.lock().await;
            let merged = crate::aim_sync::migrate_account_once(
                &self.data,
                &names,
                &self.state.mail_store,
                email,
                &items,
            )
            .await;
            if merged > 0 {
                tracing::info!(account=%email, merged, "AIM buddy list mirror: merged pre-existing buddies into the shared contact list");
            }
        }
        let contacts = self.state.mail_store.messenger_contacts(email).await;
        let names = self.names.lock().await;
        // Each contact can be addressed by several names (allocated primary,
        // friendly alias, display name) and existing SSI items may use any of
        // them; matching must consider all aliases or the mirror would drop
        // and re-create a client-placed buddy under a different alias.
        let mut desired: Vec<(String, Vec<String>)> = Vec::with_capacity(contacts.len());
        for contact in &contacts {
            let mut aliases: Vec<String> = [
                names.screen_name(contact),
                names.friendly_name(contact),
                names.display_name(contact).as_deref(),
            ]
            .into_iter()
            .flatten()
            .map(|s| s.to_ascii_lowercase())
            .collect();
            aliases.sort();
            aliases.dedup();
            if aliases.is_empty() {
                continue;
            }
            // The buddy item carries the alias the contact is presented
            // under, spelled the same way the Xfire contact list and the
            // Messenger bridge spell it: the readable `msn` suffixed alias
            // when one was allocated, otherwise the primary screen name.
            // The aliases above stay lower case because AIM compares screen
            // names case insensitively.
            let fabricate = names
                .display_name(contact)
                .or_else(|| names.friendly_name(contact).map(str::to_owned))
                .or_else(|| names.screen_name(contact).map(str::to_owned))
                .unwrap_or_else(|| aliases[0].clone());
            desired.push((fabricate, aliases));
        }
        drop(names);
        let mut all = self.feedbag.lock().await;
        let list = all.entry(email.to_owned()).or_default();
        let mut non_buddy: Vec<Vec<u8>> = Vec::new();
        let mut buddies: HashMap<String, Vec<Vec<u8>>> = HashMap::new();
        let mut max_id: u16 = 0;
        for item in list.drain(..) {
            match item_fields(&item) {
                Ok((name, _, id, 0)) => {
                    max_id = max_id.max(id);
                    buddies.entry(name.to_ascii_lowercase()).or_default().push(item);
                }
                Ok((_, _, id, _)) => {
                    max_id = max_id.max(id);
                    non_buddy.push(item);
                }
                Err(_) => non_buddy.push(item),
            }
        }
        let mut next: Vec<Vec<u8>> = non_buddy;
        let mut fabricated: usize = 0;
        let mut next_id = max_id.wrapping_add(1);
        if next_id == 0 {
            next_id = 1;
        }
        for (screen, aliases) in &desired {
            let mut found: Vec<Vec<u8>> = Vec::new();
            for alias in aliases {
                if let Some(items) = buddies.remove(alias.as_str()) {
                    found.extend(items);
                }
            }
            if !found.is_empty() {
                next.extend(found);
                continue;
            }
            {
                let name = screen.as_bytes();
                let mut item = Vec::with_capacity(name.len() + 10);
                item.extend_from_slice(&(name.len() as u16).to_be_bytes());
                item.extend_from_slice(name);
                item.extend_from_slice(&0u16.to_be_bytes()); // gid 0: default group
                item.extend_from_slice(&next_id.to_be_bytes());
                item.extend_from_slice(&0u16.to_be_bytes()); // class 0: buddy
                item.extend_from_slice(&0u16.to_be_bytes()); // no attributes
                next_id = next_id.wrapping_add(1);
                if next_id == 0 {
                    next_id = 1;
                }
                fabricated += 1;
                next.push(item);
            }
        }
        let dropped: usize = buddies.values().map(Vec::len).sum();
        *list = next;
        // Persist only when something actually changed; a mere reorder does
        // not rewrite the file.
        if fabricated == 0 && dropped == 0 {
            return Ok(());
        }
        if dropped > 0 {
            tracing::info!(account=%email, dropped, "AIM buddy list mirror: dropped stale buddies");
        }
        if fabricated > 0 {
            tracing::info!(account=%email, fabricated, "AIM buddy list mirror: added missing contacts");
        }
        let json = serde_json::to_vec(&*all)?;
        let tmp = self.data.join("aim-buddies.json.tmp");
        tokio::fs::write(&tmp, json).await?;
        tokio::fs::rename(tmp, self.data.join("aim-buddies.json")).await?;
        Ok(())
    }
}
// Netscape 7 processes the feedbag in wire order. If a buddy precedes its
// group, it treats the buddy as orphaned and sends a deletion back. Edits
// append modified entries to the persisted list, so always send the master
// group first, then the other groups, then buddies and other item types.
// Sorting a response copy preserves both the stored data and relative order.
fn order_ssi_for_clients(entries: &mut [Vec<u8>]) {
    entries.sort_by_key(|item| match item_fields(item) {
        Ok((_, 0, _, 1)) => 0,
        Ok((_, _, _, 1)) => 1,
        _ => 2,
    });
}
fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid OSCAR packet")
}
fn tlv(kind: u16, value: &[u8]) -> Vec<u8> {
    encode_tlv(&Tlv {
        kind,
        value: value.to_vec(),
    })
    .unwrap_or_default()
}
fn find<'a>(data: &'a [Tlv], kind: u16) -> Option<&'a [u8]> {
    data.iter()
        .find(|v| v.kind == kind)
        .map(|v| v.value.as_slice())
}
fn text(v: &[u8]) -> Option<&str> {
    std::str::from_utf8(v).ok()
}
fn shortstr(s: &str) -> Vec<u8> {
    let mut x = vec![s.len().min(255) as u8];
    x.extend_from_slice(&s.as_bytes()[..s.len().min(255)]);
    x
}
fn userinfo(name: &str) -> Vec<u8> {
    let mut v = shortstr(name);
    v.extend_from_slice(&[0, 0, 0, 1]);
    v.extend(tlv(1, &[0, 0x10]));
    v
}
pub(crate) fn item_fields(item: &[u8]) -> Result<(String, u16, u16, u16)> {
    if item.len() < 10 {
        bail!("short SSI item")
    };
    let n = u16::from_be_bytes([item[0], item[1]]) as usize;
    if item.len() < n + 10 {
        bail!("short SSI item")
    }
    let name = std::str::from_utf8(&item[2..n + 2])?.to_owned();
    let p = n + 2;
    let g = u16::from_be_bytes([item[p], item[p + 1]]);
    let id = u16::from_be_bytes([item[p + 2], item[p + 3]]);
    let kind = u16::from_be_bytes([item[p + 4], item[p + 5]]);
    let len = u16::from_be_bytes([item[p + 6], item[p + 7]]) as usize;
    if item.len() != n + 10 + len {
        bail!("bad SSI length")
    }
    Ok((name, g, id, kind))
}
fn parse_items(mut data: &[u8]) -> Result<Vec<Vec<u8>>> {
    let mut items = Vec::new();
    while !data.is_empty() {
        if data.len() < 2 {
            bail!("bad SSI")
        };
        let n = u16::from_be_bytes([data[0], data[1]]) as usize;
        if n > 200 || data.len() < n + 10 {
            bail!("bad SSI name")
        };
        let p = n + 8;
        let attrs = u16::from_be_bytes([data[p], data[p + 1]]) as usize;
        let size = n + 10 + attrs;
        if size > 2048 || data.len() < size {
            bail!("bad SSI attrs")
        };
        items.push(data[..size].to_vec());
        data = &data[size..];
    }
    Ok(items)
}
fn plain_html(s: &str) -> String {
    let mut out = String::new();
    let mut tag = String::new();
    let mut in_tag = false;
    for c in s.chars() {
        if c == '<' && !in_tag {
            in_tag = true;
            tag.clear();
        } else if c == '>' && in_tag {
            let t = tag.to_ascii_lowercase();
            if t.trim_start().starts_with("br") || t.trim_start().starts_with("/p") {
                out.push('\n')
            }
            in_tag = false;
        } else if in_tag {
            tag.push(c);
        } else {
            out.push(c)
        }
    }
    out.replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .chars()
        .filter(|c| *c == '\n' || *c == '\r' || *c == '\t' || !c.is_control())
        .collect()
}
struct Writer {
    stream: OwnedWriteHalf,
    seq: u16,
}
impl Writer {
    async fn flap(&mut self, ch: u8, data: Vec<u8>) -> io::Result<()> {
        let frame = Flap {
            channel: ch,
            sequence: self.seq,
            payload: data,
        }
        .encode()
        .map_err(|_| invalid())?;
        self.seq = self.seq.wrapping_add(1);
        self.stream.write_all(&frame).await
    }
    async fn snac(&mut self, f: u16, s: u16, id: u32, data: Vec<u8>) -> io::Result<()> {
        let data = Snac {
            family: f,
            subtype: s,
            flags: 0,
            request_id: id,
            data,
        }
        .encode()
        .map_err(|_| invalid())?;
        self.flap(2, data).await
    }
}
async fn reader(mut stream: tokio::net::tcp::OwnedReadHalf, tx: mpsc::Sender<Flap>) {
    loop {
        let mut h = [0; 6];
        if stream.read_exact(&mut h).await.is_err() || h[0] != b'*' {
            break;
        }
        let len = u16::from_be_bytes([h[4], h[5]]) as usize;
        let mut data = vec![0; len];
        if stream.read_exact(&mut data).await.is_err() {
            break;
        }
        if tx
            .send(Flap {
                channel: h[1],
                sequence: u16::from_be_bytes([h[2], h[3]]),
                payload: data,
            })
            .await
            .is_err()
        {
            break;
        }
    }
}
async fn next(rx: &mut mpsc::Receiver<Flap>) -> Result<Flap> {
    tokio::time::timeout(Duration::from_secs(30), rx.recv())
        .await?
        .context("connection closed")
}
async fn fail_login(w: &mut Writer, id: u32) -> Result<()> {
    w.snac(0x17, 3, id, tlv(8, &[0, 1])).await?;
    w.flap(4, vec![]).await?;
    Ok(())
}
fn roasted(data: &[u8]) -> Vec<u8> {
    let key = [
        0xf3, 0x26, 0x81, 0xc4, 0x39, 0x86, 0xdb, 0x92, 0x71, 0xa3, 0xb9, 0xe6, 0x53, 0x7a, 0x95,
        0x7c,
    ];
    data.iter()
        .enumerate()
        .map(|(i, c)| c ^ key[i % key.len()])
        .collect()
}
async fn success(
    s: &Server,
    w: &mut Writer,
    id: Option<u32>,
    name: &str,
    email: &str,
    host: &str,
) -> Result<()> {
    let cookie = s.cookie(email).await?;
    let mut data = tlv(1, name.as_bytes());
    data.extend(tlv(5, host.as_bytes()));
    data.extend(tlv(6, cookie.as_bytes()));
    if let Some(id) = id {
        w.snac(0x17, 3, id, data).await?;
        w.flap(4, vec![]).await?
    } else {
        w.flap(4, data).await?
    }
    Ok(())
}
async fn connection(s: Arc<Server>, stream: TcpStream, ppp: bool) -> Result<()> {
    tracing::info!(ppp, "AIM client connected");
    s.refresh().await?;
    let local = stream.local_addr()?;
    // The PPP adapter forwards to a dedicated loopback socket; a redirect to
    // 127.0.0.1 would address the guest itself, not the RetroWeb host.
    let host = if ppp {
        "10.3.3.1:5190".to_string()
    } else {
        s.advertised.clone().unwrap_or_else(|| local.to_string())
    };
    let (r, w) = stream.into_split();
    let (tx, mut rx) = mpsc::channel(32);
    let task = tokio::spawn(reader(r, tx));
    let mut w = Writer { stream: w, seq: 1 };
    let result = async {
        w.flap(1, vec![0, 0, 0, 1]).await?;
        let first = next(&mut rx).await?;
        if first.channel != 1 || first.payload.len() < 4 || &first.payload[..4] != [0, 0, 0, 1] {
            bail!("invalid signon")
        };
        let items = parse_tlvs(&first.payload[4..]).map_err(|_| invalid())?;
        if let Some(cookie) = find(&items, 6).and_then(text) {
            let Some(email) = s.take_cookie(cookie).await else {
                bail!("expired login cookie")
            };
            if !s
                .state
                .mail_store
                .aim_account_emails()
                .await
                .contains(&email)
            {
                bail!("account no longer exists")
            }
            return bos(s.clone(), email, &mut w, &mut rx).await;
        }
        if let Some(name) = find(&items, 1).and_then(text) {
            let email = s.email(name).await;
            let pass = find(&items, 2).map(roasted);
            let ok = match (email.as_deref(), pass.as_deref()) {
                (Some(e), Some(p)) => {
                    let input = std::str::from_utf8(p)
                        .ok()
                        .and_then(|p| crate::aim_auth::verifier(p).ok());
                    let expected = s
                        .state
                        .mail_store
                        .aim_account_salt(e)
                        .await
                        .and_then(|salt| crate::aim_auth::lookup(&s.data, e, &salt));
                    let dedicated = match (input, expected) {
                        (Some(a), Some(b)) => openssl::memcmp::eq(&a, &b),
                        _ => false,
                    };
                    // FLAP sign-on carries the roasted password, so existing
                    // mail hashes can be checked immediately without migration.
                    dedicated
                        || match std::str::from_utf8(p) {
                            Ok(password) => s
                                .state
                                .mail_store
                                .authenticate(e, password, None)
                                .await
                                .is_some(),
                            Err(_) => false,
                        }
                }
                _ => false,
            };
            tracing::info!(protocol="roasted", account_found=email.is_some(), accepted=ok, "AIM sign-in attempt");
            if ok {
                success(&s, &mut w, None, name, email.as_deref().unwrap(), &host).await?
            } else {
                w.flap(4, tlv(8, &[0, 1])).await?
            }
            return Ok(());
        }
        let f = next(&mut rx).await?;
        if f.channel != 2 {
            bail!("missing challenge request")
        };
        let q = Snac::decode(&f.payload).map_err(|_| invalid())?;
        if (q.family, q.subtype) != (0x17, 6) {
            bail!("unexpected auth request")
        };
        let v = parse_tlvs(&q.data).map_err(|_| invalid())?;
        let name = find(&v, 1).and_then(text).unwrap_or("").to_string();
        let email = s.email(&name).await;
        // Old Netscape/AIM clients use MD5(challenge + password + magic).
        // Reserve a one-use precomputed response without keeping plaintext passwords.
        let auth_state = if let Some(e) = email.as_deref() { s.state.mail_store.aim_account_auth_state(e).await } else { None };
        let weak = match (email.as_deref(), auth_state.as_ref()) {
            (Some(e), Some((salt, hash))) => crate::aim_auth::reserve_weak(&s.data, e, salt, hash)?,
            _ => None,
        };
        let weak_available = weak.is_some();
        let pending = match weak {
            Some((key, response)) => crate::aim_auth::PendingChallenge::with_weak(key, response),
            None => crate::aim_auth::PendingChallenge::new()?,
        };
        let mut challenge = (pending.key().len() as u16).to_be_bytes().to_vec();
        challenge.extend_from_slice(pending.key().as_bytes());
        w.snac(0x17, 7, q.request_id, challenge).await?;
        let f = next(&mut rx).await?;
        let q = Snac::decode(&f.payload).map_err(|_| invalid())?;
        if f.channel != 2 || (q.family, q.subtype) != (0x17, 2) {
            bail!("unexpected login")
        };
        let v = parse_tlvs(&q.data).map_err(|_| invalid())?;
        let request_name = find(&v, 1).and_then(text).unwrap_or("");
        let name_matches = crate::aim_identity::screen_key(&name)
            == crate::aim_identity::screen_key(request_name)
            && crate::aim_identity::screen_key(&name).is_some();
        let pass = find(&v, 0x25).unwrap_or(&[]);
        let verifier = if let Some(e) = email.as_deref() {
            s.state
                .mail_store
                .aim_account_salt(e)
                .await
                .and_then(|salt| crate::aim_auth::lookup(&s.data, e, &salt))
        } else {
            None
        };
        let shared = if let Some(e) = email.as_deref() {
            s.state
                .mail_store
                .aim_account_auth_state(e)
                .await
                .and_then(|(salt, hash)| crate::aim_auth::lookup_shared(&s.data, e, &salt, &hash))
        } else {
            None
        };
        let current_state = if let Some(e) = email.as_deref() { s.state.mail_store.aim_account_auth_state(e).await } else { None };
        let allow_weak = auth_state.is_some() && auth_state == current_state;
        let valid = pending.consume_either(verifier, shared, pass, allow_weak) && name_matches;
        tracing::info!(protocol="challenge", account_found=email.is_some(), shared_ready=shared.is_some(), weak_available, name_matches, accepted=valid, "AIM sign-in attempt");
        if valid {
            success(
                &s,
                &mut w,
                Some(q.request_id),
                &name,
                email.as_deref().unwrap(),
                &host,
            )
            .await?
        } else {
            fail_login(&mut w, q.request_id).await?
        }
        Ok(())
    }
    .await;
    task.abort();
    result
}
fn rights(values: &[(u16, u16)]) -> Vec<u8> {
    let mut v = Vec::new();
    for (k, n) in values {
        v.extend(tlv(*k, &n.to_be_bytes()));
    }
    v
}
fn rate_reply(version: u16) -> Vec<u8> {
    let mut b = vec![0, 1, 0, 1];
    for n in [80u32, 3000, 2000, 1000, 500, 10000, 10000] {
        b.extend(n.to_be_bytes());
    }
    if version >= 2 {
        b.extend([0, 0, 0, 0, 0]);
    }
    b.extend([0, 1]);
    let pairs = (1u16..=0x20)
        .flat_map(|f| (1u16..=0x20).map(move |s| (f, s)))
        .collect::<Vec<_>>();
    b.extend((pairs.len() as u16).to_be_bytes());
    for (f, s) in pairs {
        b.extend(f.to_be_bytes());
        b.extend(s.to_be_bytes());
    }
    b
}
async fn send_message(s: &Server, w: &mut Writer, from: &str, text: &str) -> Result<()> {
    let Some(name) = s.sender_name(from).await else {
        return Ok(());
    };
    send_message_named(w, &name, text).await
}
async fn send_message_named(w: &mut Writer, name: &str, text: &str) -> Result<()> {
    let mut b = vec![0; 8];
    b.extend([0, 1]);
    b.extend(userinfo(name));
    let html = crate::http_wire::html_escape(text).replace('\n', "<BR>");
    let content = crate::aim_wire::encode_message(&html).map_err(|_| invalid())?;
    b.extend(tlv(2, &content));
    w.snac(4, 7, 0, b).await?;
    Ok(())
}
/// Tell the other members of a room that somebody joined.
async fn notify_chat_join(s: &Server, room: &aim_chat::Room, member: &str) {
    let body = aim_chat::users_body(&[member.to_string()]);
    let senders = s.chat_senders.lock().await.clone();
    for (name, tx) in senders {
        if name.eq_ignore_ascii_case(member) {
            continue;
        }
        if !room.members.iter().any(|m| m.eq_ignore_ascii_case(&name)) {
            continue;
        }
        let _ = tx.try_send(ChatOut {
            family: aim_chat::CHAT,
            subtype: aim_chat::CHAT_USERS_JOINED,
            request_id: 0,
            data: body.clone(),
        });
    }
}

/// The frames a client receives when it joins a room, in the order the
/// reference server sends them.
///
/// The reference implementation pushes three frames when a client comes
/// online in a room: the list of users already present, the room
/// information update, and the notice that the client itself joined. The
/// order matters, because the official client closes the chat session when
/// the frames arrive in a different order.
async fn send_chat_join_sequence(
    w: &mut Writer,
    room: &aim_chat::Room,
    myname: &str,
) -> Result<()> {
    // 1. Everyone who is already in the room, excluding the newcomer.
    let others: Vec<String> = room
        .members
        .iter()
        .filter(|m| !m.eq_ignore_ascii_case(myname))
        .cloned()
        .collect();
    if !others.is_empty() {
        w.snac(
            aim_chat::CHAT,
            aim_chat::CHAT_USERS_JOINED,
            0,
            aim_chat::users_body(&others),
        )
        .await?;
    }
    // 2. The room information update.
    w.snac(
        aim_chat::CHAT,
        aim_chat::CHAT_ROOM_INFO_UPDATE,
        0,
        aim_chat::room_info_body(room),
    )
    .await?;
    Ok(())
}

/// Tell the other members of a room that somebody left.
async fn notify_chat_leave(s: &Server, room: &aim_chat::Room, member: &str) {
    let body = aim_chat::users_body(&[member.to_string()]);
    let senders = s.chat_senders.lock().await.clone();
    for (name, tx) in senders {
        if name.eq_ignore_ascii_case(member) {
            continue;
        }
        if !room.members.iter().any(|m| m.eq_ignore_ascii_case(&name)) {
            continue;
        }
        let _ = tx.try_send(ChatOut {
            family: aim_chat::CHAT,
            subtype: aim_chat::CHAT_USERS_LEFT,
            request_id: 0,
            data: body.clone(),
        });
    }
}

/// Relay a chat message to the members of its room.
async fn relay_chat_message(
    s: &Server,
    sender: &str,
    message: &aim_chat::ChatMessage,
    text: &str,
) {
    let Some(room) = s.chat.lock().await.get(message.cookie).cloned() else {
        return;
    };
    if !room.members.iter().any(|m| m.eq_ignore_ascii_case(sender)) {
        return;
    }
    let targets: Vec<String> = match message.whisper_to() {
        Some(name) if !message.is_public() => vec![name],
        _ => room.members.clone(),
    };
    let info = aim_chat::message_info(text);
    let body = aim_chat::chat_message_body(
        message.cookie,
        message.channel,
        &aim_chat::user_info(sender),
        &info,
        &[],
    );
    let senders = s.chat_senders.lock().await.clone();
    for (name, tx) in &senders {
        if name.eq_ignore_ascii_case(sender) {
            continue;
        }
        if !targets.iter().any(|t| t.eq_ignore_ascii_case(name)) {
            continue;
        }
        let _ = tx.try_send(ChatOut {
            family: aim_chat::CHAT,
            subtype: aim_chat::CHAT_MSG_TO_CLIENT,
            request_id: 0,
            data: body.clone(),
        });
    }
    // A client that asks for the reflection sees its own message again.
    if message.wants_reflection() {
        if let Some(tx) = senders.get(sender) {
            let _ = tx.try_send(ChatOut {
                family: aim_chat::CHAT,
                subtype: aim_chat::CHAT_MSG_TO_CLIENT,
                request_id: 0,
                data: body,
            });
        }
    }
}

async fn bos(
    s: Arc<Server>,
    email: String,
    w: &mut Writer,
    rx: &mut mpsc::Receiver<Flap>,
) -> Result<()> {
    let myname = s.screen(&email).await.context("missing AIM alias")?;
    let mut groups = Vec::new();
    for f in [1u16, 2, 3, 4, 9, 0x0d, 0x0e, 0x13] {
        groups.extend(f.to_be_bytes());
    }
    w.snac(1, 3, 0, groups).await?;
    let mut version = 1;
    let mut online = None;
    let mut aim_rx: Option<mpsc::Receiver<AimEvent>> = None;
    let active = Arc::new(AtomicBool::new(true));
    let session_id = format!("aim:{}:{}", email, crate::aim_auth::challenge()?);
    let mut watches = HashSet::<String>::new();
    let mut seen = HashMap::<String, bool>::new();
    let mut peer_names = HashMap::<String, String>::new();
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    // Chat pushes (joins, leaves, room messages) arrive on this channel.
    let (chat_tx, mut chat_rx) = mpsc::channel::<ChatOut>(64);
    s.chat_senders
        .lock()
        .await
        .insert(myname.clone(), chat_tx);
    {
        let list = s
            .feedbag
            .lock()
            .await
            .get(&email)
            .cloned()
            .unwrap_or_default();
        for item in list {
            if let Ok((name, _, _, 0)) = item_fields(&item) {
                watches.insert(name);
            }
        }
    }
    let result:Result<()>=async {loop {tokio::select! {
 frame=rx.recv()=>{let Some(frame)=frame else{break};if frame.channel==4{break}if frame.channel==5{continue}if frame.channel!=2{continue}let q=Snac::decode(&frame.payload).map_err(|_|invalid())?;
 match (q.family,q.subtype) {
 (1,0x17)=>{for pair in q.data.chunks_exact(4){if pair[0..2]==[0,1]{version=u16::from_be_bytes([pair[2],pair[3]]);}}w.snac(1,0x18,q.request_id,q.data).await?},
 (1,6)=>w.snac(1,7,q.request_id,rate_reply(version)).await?,
 (1,0x0e)=>w.snac(1,0x0f,q.request_id,userinfo(&myname)).await?,
 (1,2)=>{if online.is_none(){let (g,receiver)=s.state.messenger.aim_connect(&email,&s.state.mail_store).await;online=Some(g);aim_rx=Some(receiver);}},
 (2,2)=>w.snac(2,3,q.request_id,rights(&[(1,1000),(2,1000),(3,1000),(4,1000),(5,1000)])).await?,
 (3,2)=>w.snac(3,3,q.request_id,rights(&[(1,100),(2,100),(3,100),(4,100)])).await?,
 (3,4)|(3,5)=>{let mut rest=q.data.as_slice();while !rest.is_empty(){let n=rest[0] as usize;rest=&rest[1..];if rest.len()<n{break}if let Ok(name)=std::str::from_utf8(&rest[..n]){if q.subtype==4{watches.insert(name.to_owned());}else{watches.remove(name);seen.remove(name);}}rest=&rest[n..];}},
 (4,4)=>{let mut b=vec![0,100];b.extend(3u32.to_be_bytes());for n in [1664u16,999,999]{b.extend(n.to_be_bytes())}b.extend(0u32.to_be_bytes());w.snac(4,5,q.request_id,b).await?},
 (4,6)=>{if online.is_none()||q.data.len()<11{continue}s.refresh().await?;let channel=u16::from_be_bytes([q.data[8],q.data[9]]);let n=q.data[10] as usize;if channel!=1||q.data.len()<11+n{continue}let name=text(&q.data[11..11+n]).unwrap_or("");let attrs=parse_tlvs(&q.data[11+n..]).map_err(|_|invalid())?;let Some(raw)=find(&attrs,2) else {continue};let msg=crate::aim_wire::decode_message(raw).map_err(|_|invalid())?;let msg=plain_html(&msg);let target=s.email(name).await;let delivered=if let Some(target)=target {peer_names.insert(target.clone(),name.to_owned());if target=="echo@hotmail.com" {send_message_named(w,name,&msg).await?;true}else if s.state.bots.get(&target).await.is_some(){let reply=s.state.bots.reply_in_messenger_session(&target,&email,&msg,&session_id,&active).await.unwrap_or_else(|_|crate::bots::UNAVAILABLE_REPLY.to_string());if active.load(Ordering::Acquire){send_message_named(w,name,&reply).await?};true}else{s.state.messenger.aim_send(&email,&target,&msg,&s.state.mail_store).await}}else{false};if !delivered {w.snac(4,1,q.request_id,vec![0,4]).await?;} else if find(&attrs,3).is_some(){let mut b=q.data[..10].to_vec();b.extend(shortstr(name));w.snac(4,12,q.request_id,b).await?}},
 (9,2)=>w.snac(9,3,q.request_id,rights(&[(1,100),(2,100)])).await?,
 (aim_chat::CHAT_NAV,aim_chat::NAV_REQUEST_CHAT_RIGHTS)=>{w.snac(aim_chat::CHAT_NAV,aim_chat::NAV_INFO,q.request_id,aim_chat::nav_info(None,None)).await?},
 (aim_chat::CHAT_NAV,aim_chat::NAV_REQUEST_EXCHANGE_INFO)=>{let exchange=if q.data.len()>=2{u16::from_be_bytes([q.data[0],q.data[1]])}else{aim_chat::PUBLIC_EXCHANGE};w.snac(aim_chat::CHAT_NAV,aim_chat::NAV_INFO,q.request_id,aim_chat::nav_info(Some(exchange),None)).await?},
 (aim_chat::CHAT_NAV,aim_chat::NAV_REQUEST_ROOM_INFO)=>{let Some(request)=aim_chat::parse_room_request(&q.data) else {continue};let Some(cookie)=request.cookie_number() else {continue};let room=s.chat.lock().await.join(cookie,&myname);if let Some(room)=room{w.snac(aim_chat::CHAT_NAV,aim_chat::NAV_INFO,q.request_id,aim_chat::nav_info(None,Some(&room))).await?;send_chat_join_sequence(w,&room,&myname).await?;notify_chat_join(&s,&room,&myname).await;}},
 (aim_chat::CHAT_NAV,aim_chat::NAV_CREATE_ROOM)=>{let Some(request)=aim_chat::parse_room_request(&q.data) else {continue};let name=request.room_name().unwrap_or_else(||"RetroWeb Chat".to_string());let exchange=if request.exchange==aim_chat::PUBLIC_EXCHANGE{aim_chat::PUBLIC_EXCHANGE}else{aim_chat::PRIVATE_EXCHANGE};let room=s.chat.lock().await.create(&myname,exchange,&name);tracing::info!(room=%name,cookie=room.cookie,members=room.members.len(),"AIM chat room created");w.snac(aim_chat::CHAT_NAV,aim_chat::NAV_INFO,q.request_id,aim_chat::nav_info(None,Some(&room))).await?;},
 (aim_chat::CHAT,aim_chat::CHAT_MSG_TO_HOST)=>{let Some(message)=aim_chat::parse_chat_message(&q.data) else {continue};let Some(text)=message.text() else {continue};relay_chat_message(&s,&myname,&message,&text).await;},
 (0x13,2)=>{let mut values=Vec::new();for _ in 0..32{values.extend(100u16.to_be_bytes())};let mut b=tlv(4,&values);b.extend(rights(&[(3,200),(5,200),(6,200)]));w.snac(0x13,3,q.request_id,b).await?},
 (0x13,4)|(0x13,5)=>{if let Err(e)=s.reconcile_with_mail_store(&email).await{tracing::debug!(error=%e,"AIM buddy list mirror failed")}let mut entries=s.feedbag.lock().await.get(&email).cloned().unwrap_or_default();order_ssi_for_clients(&mut entries);let count=entries.len();let modified=if count==0{0}else{tokio::fs::metadata(s.data.join("aim-buddies.json")).await.ok().and_then(|m|m.modified().ok()).and_then(|t|t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d|d.as_secs().min(u32::MAX as u64) as u32).unwrap_or(1).max(1)};tracing::info!(request=q.subtype,items=count,"AIM buddy list requested");let mut b=vec![0];b.extend((count as u16).to_be_bytes());for item in entries{b.extend(item)}b.extend(modified.to_be_bytes());w.snac(0x13,6,q.request_id,b).await?},
 (0x13,8)|(0x13,9)|(0x13,10)=>{let count=parse_items(&q.data).map(|v|v.len()).unwrap_or(1).max(1);let result=s.save_ssi(&email,q.subtype,&q.data).await;let ok=result.is_ok();if let Err(e)=result{tracing::warn!(operation=q.subtype,items=count,error=%e,"AIM buddy list update failed")}else{tracing::info!(operation=q.subtype,items=count,"AIM buddy list updated")};let mut status=Vec::new();for _ in 0..count{status.extend(if ok{[0,0]}else{[0,0x0a]});}w.snac(0x13,0x0e,q.request_id,status).await?;if ok {s.sync_shared_from_edit(&email,q.subtype,&q.data).await;if let Err(e)=s.reconcile_with_mail_store(&email).await{tracing::debug!(error=%e,"AIM buddy list mirror failed")}for item in parse_items(&q.data).unwrap_or_default(){if let Ok((name,_,_,0))=item_fields(&item){if q.subtype==10{watches.remove(&name);seen.remove(&name);}else{watches.insert(name);}}}}},
 _=>{}
 }},
 event=async {match &mut aim_rx {Some(r)=>r.recv().await,None=>std::future::pending().await}}=>{match event {Some(AimEvent::Message{from,text,msn_initiated})=>{if msn_initiated {send_message(&s,w,&from,&text).await?}else if let Some(name)=peer_names.get(&from){send_message_named(w,name,&text).await?}else{send_message(&s,w,&from,&text).await?}},None=>break}},
 chat=chat_rx.recv()=>{if let Some(out)=chat{w.snac(out.family,out.subtype,out.request_id,out.data).await?}},
 _=tick.tick(),if online.is_some()=>{s.refresh().await?;for name in watches.clone(){let is=match s.email(&name).await {Some(e)=>s.online(&e).await,None=>false};if seen.get(&name).copied()!=Some(is){if is {w.snac(3,0x0b,0,userinfo(&name)).await?}else if seen.contains_key(&name){w.snac(3,0x0c,0,userinfo(&name)).await?}seen.insert(name,is);}}}
 }}Ok(())}.await;
    // Leave every chat room and tell the other members that we are gone.
    s.chat_senders.lock().await.remove(&myname);
    let cookies = s.chat.lock().await.rooms_of(&myname);
    for cookie in cookies {
        let room = s.chat.lock().await.leave(cookie, &myname);
        if let Some(room) = room {
            notify_chat_leave(&s, &room, &myname).await;
        }
    }
    active.store(false, Ordering::Release);
    s.state.bots.reset_messenger_session(&session_id).await;
    if let Some(g) = online {
        s.state
            .messenger
            .aim_disconnect(&email, g, &s.state.mail_store)
            .await;
    }
    result
}
pub(crate) async fn serve(
    state: Arc<AppState>,
    bind: String,
    advertised: Option<String>,
) -> Result<()> {
    let addr: SocketAddr = bind.parse().context("invalid RETROWEB_AIM_LISTEN")?;
    let s = Server::new(state, advertised).context("AIM server setup")?;
    s.refresh().await.context("AIM identity refresh")?;
    // Fold pre-existing AIM buddies (created before the shared-list mirror,
    // or restored from a backup) into the shared contact list once at boot,
    // so Xfire/MSN friends see them without waiting for an AIM session.
    {
        let names = s.names.lock().await;
        let merged = crate::aim_sync::merge_from_disk(&s.data, &names, &s.state.mail_store).await;
        if merged > 0 {
            tracing::info!(merged, "AIM buddy list mirror: merged buddies into the shared contact list at startup");
        }
    }
    let listener = TcpListener::bind(addr).await?;
    // Internal PPP socket is separate so BOS can advertise a guest-reachable
    // gateway while direct host connections keep their own address. Both use
    // the same Server (cookies, identity, SSI and presence).
    let ppp_listener = TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 15190))
        .await
        .context("AIM internal PPP port 15190 unavailable")?;
    tracing::info!(%addr, "native AIM TCP listener ready");
    loop {
        let ((stream, peer), ppp) = tokio::select! {
            result=listener.accept() => (result?,false),
            result=ppp_listener.accept() => (result?,true),
        };
        let s = s.clone();
        tokio::spawn(async move {
            if let Err(e) = connection(s, stream, ppp).await {
                tracing::debug!(%peer,%e,"AIM connection ended");
            }
        });
    }
}
