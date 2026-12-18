//! Narrow MSNP9 display-picture provider for character-card bots.
//! MSNObject and P2Pv1 wire formats follow the MSNC protocol documentation.
use base64::{engine::general_purpose::STANDARD, Engine};
use percent_encoding::{utf8_percent_encode, NON_ALPHANUMERIC};
use std::sync::atomic::{AtomicU32, Ordering};

static NEXT: AtomicU32 = AtomicU32::new(1000);
const OBJECT_GUID: &str = "{A4268EEC-FEC5-49E5-95C3-F126696BDBF6}";
const MAX_SLP: usize = 8192;

pub struct Avatar {
    pub png: Vec<u8>,
    pub object: String,
    sha: String,
}
impl Avatar {
    pub fn from_bot(bot: &crate::bots::BotConfig) -> Option<Self> {
        let data = STANDARD.decode(bot.avatar_png.as_deref()?).ok()?;
        if data.len() > 100_000 || !data.starts_with(b"\x89PNG\r\n\x1a\n") { return None; }
        let sha = STANDARD.encode(openssl::sha::sha1(&data));
        let fields = format!("Creator{}Size{}Type3Locationavatar.pngFriendlyAAA=SHA1D{}", bot.email, data.len(), sha);
        let checksum = STANDARD.encode(openssl::sha::sha1(fields.as_bytes()));
        let object = format!("<msnobj Creator=\"{}\" Size=\"{}\" Type=\"3\" Location=\"avatar.png\" Friendly=\"AAA=\" SHA1D=\"{}\" SHA1C=\"{}\"/>", bot.email, data.len(), sha, checksum);
        Some(Self { png: data, object, sha })
    }
    pub fn wire_object(&self) -> String { utf8_percent_encode(&self.object, NON_ALPHANUMERIC).to_string() }
}

#[derive(Default)]
pub struct Assembly { id: u32, size: usize, bytes: Vec<u8> }
#[derive(Clone, Copy)]
struct Header { session: u32, id: u32, offset: u64, total: u64, length: u32, flags: u32, ack_id: u32 }
fn u32le(bytes: &[u8], pos: usize) -> u32 { u32::from_le_bytes(bytes[pos..pos+4].try_into().unwrap()) }
fn u64le(bytes: &[u8], pos: usize) -> u64 { u64::from_le_bytes(bytes[pos..pos+8].try_into().unwrap()) }
fn read_header(bytes: &[u8]) -> Option<Header> {
    if bytes.len() < 52 { return None; }
    let h = Header { session: u32le(bytes, 0), id: u32le(bytes, 4), offset: u64le(bytes, 8), total: u64le(bytes, 16), length: u32le(bytes, 24), flags: u32le(bytes, 28), ack_id: u32le(bytes, 32) };
    if 48usize.checked_add(h.length as usize)?.checked_add(4)? != bytes.len() { return None; }
    if h.offset.checked_add(h.length as u64)? > h.total && h.flags & 2 == 0 { return None; }
    Some(h)
}
fn identifier() -> u32 { NEXT.fetch_add(1, Ordering::Relaxed) }
fn packet(session: u32, id: u32, offset: u64, total: u64, flags: u32, ack_id: u32, ack_uid: u32, ack_size: u64, data: &[u8], footer: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(52+data.len());
    out.extend_from_slice(&session.to_le_bytes()); out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(&offset.to_le_bytes()); out.extend_from_slice(&total.to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes()); out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&ack_id.to_le_bytes()); out.extend_from_slice(&ack_uid.to_le_bytes());
    out.extend_from_slice(&ack_size.to_le_bytes()); out.extend_from_slice(data); out.extend_from_slice(&footer.to_be_bytes()); out
}
fn message(to: &str, from: &str, name: &str, packet: Vec<u8>) -> Vec<u8> {
    let mut body = format!("MIME-Version: 1.0\r\nContent-Type: application/x-msnmsgrp2p\r\nP2P-Dest: {to}\r\n\r\n").into_bytes();
    body.extend_from_slice(&packet);
    const NAME_ESCAPE: &percent_encoding::AsciiSet = &percent_encoding::CONTROLS.add(b' ').add(b'%').add(b'@');
    let encoded_name = utf8_percent_encode(name, NAME_ESCAPE);
    let mut frame = format!("MSG {from} {encoded_name} {}\r\n", body.len()).into_bytes(); frame.extend_from_slice(&body); frame
}
fn emit_chunks(out: &mut Vec<Vec<u8>>, to: &str, from: &str, name: &str, session: u32, flags: u32, footer: u32, data: &[u8]) {
    let id = identifier(); let ack_id = identifier();
    for (index, chunk) in data.chunks(1202).enumerate() {
        out.push(message(to, from, name, packet(session, id, (index * 1202) as u64, data.len() as u64, flags, ack_id, 0, 0, chunk, footer)));
    }
}
fn field<'a>(text: &'a str, key: &str) -> Option<&'a str> {
    text.lines().filter_map(|l| l.split_once(':')).find(|(k,_)| k.trim().eq_ignore_ascii_case(key)).map(|(_,v)| v.trim())
}
fn token_ok(s: &str) -> bool { !s.is_empty() && s.len() <= 100 && s.bytes().all(|c| c.is_ascii_alphanumeric() || b"{}-_".contains(&c)) }

/// Process an authenticated, already-routed bot SB message. Only display-picture
/// invitations for the currently advertised object are served; other P2P types are ignored.
pub fn respond(assembly: &mut Assembly, bot: &crate::bots::BotConfig, peer: &str, name: &str, payload: &[u8]) -> Vec<Vec<u8>> {
    let Some(split) = payload.windows(4).position(|v| v == b"\r\n\r\n") else { return vec![] };
    let Ok(mime) = std::str::from_utf8(&payload[..split]) else { return vec![] };
    if !field(mime, "Content-Type").is_some_and(|v| v.eq_ignore_ascii_case("application/x-msnmsgrp2p")) || !field(mime, "P2P-Dest").is_some_and(|v| v.eq_ignore_ascii_case(&bot.email)) { return vec![]; }
    let bytes = &payload[split+4..];
    let Some(h) = read_header(bytes) else { return vec![] };
    if h.flags != 0 || h.session != 0 || h.total == 0 || h.total as usize > MAX_SLP { return vec![]; }
    let part = &bytes[48..48+h.length as usize];
    if h.offset == 0 { assembly.id = h.id; assembly.size = h.total as usize; assembly.bytes.clear(); }
    if assembly.id != h.id || assembly.size != h.total as usize || assembly.bytes.len() != h.offset as usize { *assembly = Assembly::default(); return vec![]; }
    assembly.bytes.extend_from_slice(part);
    if assembly.bytes.len() != assembly.size { return vec![]; }
    let Ok(text) = std::str::from_utf8(&assembly.bytes) else { *assembly = Assembly::default(); return vec![] };
    let text = text.trim_end_matches('\0');
    let Some((head, body)) = text.split_once("\r\n\r\n") else { *assembly = Assembly::default(); return vec![] };
    let mut out = vec![message(peer, &bot.email, name, packet(0, identifier(), 0, h.total, 2, h.id, h.ack_id, h.total, &[], 0))];
    if head.lines().next().is_some_and(|line| line.starts_with("INVITE ")) && field(head, "Content-Type").is_some_and(|v| v.eq_ignore_ascii_case("application/x-msnmsgr-sessionreqbody")) && field(body, "EUF-GUID").is_some_and(|v| v.eq_ignore_ascii_case(OBJECT_GUID)) && field(body, "AppID") == Some("1") {
        if let (Some(avatar), Some(id), Some(context), Some(call), Some(via)) = (Avatar::from_bot(bot), field(body, "SessionID").and_then(|v| v.parse::<u32>().ok()).filter(|v| *v != 0), field(body, "Context").and_then(|v| STANDARD.decode(v).ok()), field(head, "Call-ID"), field(head, "Via")) {
            let branch = via.split("branch=").nth(1).unwrap_or("").trim();
            let context = String::from_utf8_lossy(&context);
            if token_ok(call) && token_ok(branch) && context.contains(&format!("SHA1D=\"{}\"", avatar.sha)) && context.contains("Type=\"3\"") {
                let body = format!("SessionID: {id}\r\n\r\n\0");
                let cseq = field(head, "CSeq").and_then(|v| v.split_whitespace().next()).and_then(|v| v.parse::<u32>().ok()).unwrap_or(0).saturating_add(1);
                let slp = format!("MSNSLP/1.0 200 OK\r\nTo: <msnmsgr:{peer}>\r\nFrom: <msnmsgr:{}>\r\nVia: MSNSLP/1.0/TLP ;branch={branch}\r\nCSeq: {cseq}\r\nCall-ID: {call}\r\nMax-Forwards: 0\r\nContent-Type: application/x-msnmsgr-sessionreqbody\r\nContent-Length: {}\r\n\r\n{body}", bot.email, body.len());
                emit_chunks(&mut out, peer, &bot.email, name, 0, 0, 0, slp.as_bytes());
                emit_chunks(&mut out, peer, &bot.email, name, id, 0, 1, &[0,0,0,0]);
                emit_chunks(&mut out, peer, &bot.email, name, id, 0x20, 1, &avatar.png);
            }
        }
    }
    *assembly = Assembly::default();
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    fn bot() -> crate::bots::BotConfig {
        let mut png = b"\x89PNG\r\n\x1a\n".to_vec();
        // Exercise multiple transfer chunks without needing an image codec here.
        png.extend((0..3000).map(|n| (n % 251) as u8));
        crate::bots::BotConfig { api_key: String::new(), clear_api_key: false, sampling: Default::default(), email: "bot@hotmail.com".into(), url: "http://localhost:5001".into(), model: "".into(), character: None, avatar_png: Some(STANDARD.encode(png)) }
    }
    fn incoming(data: &[u8], offset: usize, total: usize, id: u32) -> Vec<u8> {
        let mut m = b"MIME-Version: 1.0\r\nContent-Type: application/x-msnmsgrp2p\r\nP2P-Dest: bot@hotmail.com\r\n\r\n".to_vec();
        m.extend(packet(0, id, offset as u64, total as u64, 0, 123, 0, 0, data, 0)); m
    }
    fn content(frame: &[u8]) -> (&[u8], Header) {
        let end = frame.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        let p = &frame[end+4..]; (p, read_header(p).unwrap())
    }
    #[test]
    fn object_request_sends_ack_session_response_and_chunked_image() {
        let b = bot(); let a = Avatar::from_bot(&b).unwrap();
        let context = STANDARD.encode(format!("{}\0", a.object));
        let slp = format!("INVITE MSNMSGR:bot@hotmail.com MSNSLP/1.0\r\nVia: MSNSLP/1.0/TLP ;branch={{ABC}}\r\nCall-ID: {{DEF}}\r\nCSeq: 0\r\nContent-Type: application/x-msnmsgr-sessionreqbody\r\n\r\nEUF-GUID: {OBJECT_GUID}\r\nSessionID: 42\r\nAppID: 1\r\nContext: {context}\r\n\r\n\0");
        let mut assembly = Assembly::default();
        let split = 200;
        assert!(respond(&mut assembly, &b, "alice@hotmail.com", "Ada", &incoming(&slp.as_bytes()[..split], 0, slp.len(), 99)).is_empty());
        let frames = respond(&mut assembly, &b, "alice@hotmail.com", "Ada", &incoming(&slp.as_bytes()[split..], split, slp.len(), 99));
        assert_eq!(frames.len(), 6);
        let (_, ack) = content(&frames[0]); assert_eq!(ack.flags, 2); assert_eq!(ack.ack_id, 99);
        let (p, slp_header) = content(&frames[1]); assert_eq!(slp_header.session, 0); assert!(String::from_utf8_lossy(&p[48..48+slp_header.length as usize]).contains("MSNSLP/1.0 200 OK"));
        let (_, prep) = content(&frames[2]); assert_eq!((prep.session,prep.flags,prep.total), (42,0,4));
        let mut data = Vec::new(); let mut expected_offset = 0;
        for frame in &frames[3..] {
            let (p, h) = content(frame); assert_eq!((h.session,h.flags,h.total,h.offset), (42, 0x20, a.png.len() as u64, expected_offset));
            data.extend_from_slice(&p[48..48+h.length as usize]); expected_offset += h.length as u64;
        }
        assert_eq!(data, a.png);
        let bad = slp.replace("Type=", "not-matched=").replace(&context, &STANDARD.encode("<msnobj Type=\"3\" SHA1D=\"WRONG\"/>"));
        assert_eq!(respond(&mut assembly, &b, "alice@hotmail.com", "Ada", &incoming(bad.as_bytes(), 0, bad.len(), 101)).len(), 1);
    }
}
