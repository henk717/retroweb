//! Minimal Cisco/Linksys flat-profile provisioning for the first FXS line.
//! Keep the profile URL private: the ATA must receive its SIP password.
use std::net::{IpAddr, SocketAddr};

use crate::config::{AppState, SipAccount, SipServerSettings};
use crate::http_wire::{HttpResponse, ParsedRequest};

pub(crate) const PROFILE_PREFIX: &str = "/_ata/provision/";
pub(crate) const GENERIC_PROFILE: &str = "/_ata/provision/default.xml";

pub(crate) fn new_token() -> anyhow::Result<String> {
    let mut random = [0u8; 32];
    openssl::rand::rand_bytes(&mut random)?;
    Ok(hex::encode(random))
}

fn valid_token(token: &str) -> bool {
    token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit())
}

/// HTTP's Host names the SIP host, not its port. Older HTTP/1.0 ATAs may omit
/// Host, in which case use the address actually accepted by our listening socket.
fn sip_proxy(host_header: Option<&str>, local_ip: Option<IpAddr>, sip: &SipServerSettings) -> anyhow::Result<String> {
    let host = match host_header {
        Some(authority) => {
            anyhow::ensure!(!authority.is_empty() && !authority.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, '/' | '\\' | '@' | '?' | '#')), "invalid request Host");
            let url = url::Url::parse(&format!("http://{authority}/"))?;
            url.host_str().ok_or_else(|| anyhow::anyhow!("missing request host"))?.to_string()
        }
        None => match local_ip {
            Some(IpAddr::V4(ip)) if !ip.is_unspecified() => ip.to_string(),
            Some(IpAddr::V6(ip)) if !ip.is_unspecified() => format!("[{ip}]"),
            _ => anyhow::bail!("request did not identify a usable host"),
        },
    };
    let port = sip.bind_address.parse::<SocketAddr>()?.port();
    anyhow::ensure!(port != 0, "configure a fixed SIP listen port before provisioning");
    Ok(if port == 5060 { host } else { format!("{host}:{port}") })
}

fn xml_text(value: &str) -> anyhow::Result<String> {
    let mut out = String::new();
    for c in value.chars() {
        match c {
            '&' => out.push_str("&amp;"), '<' => out.push_str("&lt;"), '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"), '\'' => out.push_str("&apos;"),
            '\r' => out.push_str("&#13;"), '\n' => out.push_str("&#10;"), '\t' => out.push_str("&#9;"),
            c if ('\u{20}'..='\u{d7ff}').contains(&c) || ('\u{e000}'..='\u{fffd}').contains(&c) || c >= '\u{10000}' => out.push(c),
            _ => anyhow::bail!("SIP account contains a character not permitted in XML"),
        }
    }
    Ok(out)
}

fn render_profile(proxy: &str, account: &SipAccount) -> anyhow::Result<String> {
    // Deliberately omit global, provisioning, regional and Line 2 fields.
    // Only settings necessary for the modem's Line 1 are supplied.
    let user = account.username.trim();
    let fields = [
        ("Line_Enable", "Yes"),
        ("Proxy", proxy),
        ("Outbound_Proxy", ""),
        ("Use_Outbound_Proxy", "No"),
        ("Registrar_Server", ""),
        ("Register", "Yes"),
        ("Register_Expires", "60"),
        ("Make_Call_Without_Reg", "No"),
        ("Ans_Call_Without_Reg", "No"),
        ("Use_DNS_SRV", "No"),
        ("DNS_SRV_Auto_Prefix", "No"),
        ("SIP_Transport", "UDP"),
        // Adaptive jitter changes disrupt modem timing. Preserve the existing
        // Network_Jitter_Level so the operator can size the fixed buffer.
        ("Jitter_Buffer_Adjustment", "No"),
        ("Display_Name", user),
        ("User_ID", user),
        ("Password", &account.password),
        ("Use_Auth_ID", "No"),
        ("Auth_ID", ""),
        ("Call_Waiting_Serv", "No"),
        ("Three_Way_Call_Serv", "No"),
        ("Preferred_Codec", "G711u"),
        ("Second_Preferred_Codec", "G711a"),
        ("Use_Pref_Codec_Only", "Yes"),
        ("Use_Remote_Pref_Codec", "No"),
        ("Silence_Supp_Enable", "No"),
        ("Echo_Canc_Enable", "No"),
        ("FAX_V21_Detect_Enable", "Yes"),
        ("FAX_CNG_Detect_Enable", "No"),
        ("FAX_Passthru_Codec", "G711u"),
        ("FAX_Codec_Symmetric", "Yes"),
        ("FAX_Passthru_Method", "None"),
        ("FAX_Process_NSE", "No"),
        ("FAX_Disable_ECAN", "No"),
        ("FAX_Enable_T38", "No"),
        ("DTMF_Process_INFO", "Yes"),
        ("DTMF_Process_AVT", "Yes"),
        ("DTMF_Tx_Method", "Auto"),
        ("DTMF_Tx_Mode", "Strict"),
        ("Modem_Line", "No"),
        // A single digit followed by zero or more digits. Let the gateway
        // route both short extensions and longer custom phone numbers.
        ("Dial_Plan", "(xx.)"),
    ];
    let mut xml = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<flat-profile>\n");
    for (name, value) in fields {
        let element = format!("{name}_1_");
        // Cisco's provisioning format distinguishes <tag/> (leave current
        // value alone) from <tag></tag> (assign the empty string). In
        // particular we must clear stale proxy, auth ID and password values.
        xml.push_str(&format!("  <{element} ua=\"na\">{}</{element}>\n", xml_text(value)?));
    }
    xml.push_str("</flat-profile>\n");
    Ok(xml)
}

fn not_found() -> HttpResponse {
    HttpResponse::error_json(404, "Not Found", "No such resource").with_header("Cache-Control", "no-store")
}

pub(crate) async fn serve(state: &AppState, path: &str, req: &ParsedRequest, local_ip: Option<IpAddr>) -> HttpResponse {
    if !matches!(req.method.as_str(), "GET" | "HEAD") { return not_found(); }
    let settings = state.settings.read().await;
    let generic = SipAccount { username: "retroweb".into(), password: String::new(), realm: String::new() };
    let account = if path == GENERIC_PROFILE {
        // The gateway accepts arbitrary adapter users only when no accounts
        // exist. Never give a generic device someone else's credentials.
        if settings.sip_server.accounts.iter().any(|a| !a.username.trim().is_empty()) { return not_found(); }
        &generic
    } else {
        let Some(token) = path.strip_prefix(PROFILE_PREFIX).and_then(|p| p.strip_suffix(".xml")) else { return not_found(); };
        if !valid_token(token) { return not_found(); }
        // Tokens are private bearer capabilities, not SIP passwords or usernames.
        // Compare fixed-length tokens in constant time and only use saved accounts.
        let Some((username, _)) = settings.ata_provision_tokens.iter().find(|(_, value)| {
            valid_token(value) && openssl::memcmp::eq(token.as_bytes(), value.as_bytes())
        }) else { return not_found(); };
        let mut accounts = settings.sip_server.accounts.iter().filter(|a| a.username.trim() == username);
        let Some(account) = accounts.next() else { return not_found(); };
        if accounts.next().is_some() { return not_found(); }
        account
    };
    let result = sip_proxy(req.header("host"), local_ip, &settings.sip_server)
        .and_then(|proxy| render_profile(&proxy, account));
    match result {
        Ok(xml) => HttpResponse::ok("text/xml; charset=utf-8", xml.into_bytes(), "ata-provision")
            .with_header("Cache-Control", "no-store, private")
            .with_header("Pragma", "no-cache")
            .with_header("Referrer-Policy", "no-referrer")
            .with_header("X-Content-Type-Options", "nosniff"),
        Err(_) => HttpResponse::error_json(400, "Bad Request", "Invalid ATA host, SIP listen port or account configuration")
            .with_header("Cache-Control", "no-store"),
    }
}
