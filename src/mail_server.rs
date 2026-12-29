//! Built-in Multi-Provider E-Mail Account Store & Live SMTP / POP3 / IMAP4rev1 Servers
//! for Prodigy (`@prodigy.net`), America Online (`@aol.com`), MSN Hotmail (`@hotmail.com`),
//! and MindSpring (`@mindspring.com`).

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Result};
use base64::Engine;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Mutex, RwLock};
use tracing::{info, warn};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MailProvider {
    Hotmail,
    Aol,
    Prodigy,
    MindSpring,
    Yahoo,
}

impl MailProvider {
    pub fn primary_domain(self) -> &'static str {
        match self {
            Self::Hotmail => "hotmail.com",
            Self::Aol => "aol.com",
            Self::Prodigy => "prodigy.net",
            Self::MindSpring => "mindspring.com",
            Self::Yahoo => "yahoo.com",
        }
    }

    pub fn display_name(self) -> &'static str {
        match self {
            Self::Hotmail => "MSN Hotmail",
            Self::Aol => "America Online (AOL NetMail)",
            Self::Prodigy => "Prodigy Internet Mail",
            Self::MindSpring => "MindSpring PostOffice",
            Self::Yahoo => "Yahoo! Mail",
        }
    }

}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MailAccount {
    pub email: String,
    pub username: String,
    pub domain: String,
    pub full_name: String,
    pub provider: MailProvider,
    pub salt: String,
    pub password_hash: String,
    pub created_date: String,
    #[serde(default)]
    pub messenger_contacts: Vec<String>,
    #[serde(default)]
    pub messenger_contact_names: HashMap<String, String>,
    #[serde(default)]
    pub messenger_groups: HashMap<String, String>,
    #[serde(default)]
    pub messenger_contact_groups: HashMap<String, Vec<String>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct PublicAccountSummary {
    pub email: String,
    pub full_name: String,
    pub provider: MailProvider,
    pub created_date: String,
    pub inbox_count: usize,
    pub unread_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MailMessage {
    pub uid: u64,
    pub folder: String, // "INBOX", "Sent", "Drafts", "Trash"
    pub from: String,
    pub to: String,
    pub subject: String,
    pub date_rfc2822: String,
    pub date_short: String,
    pub internal_date: String,
    pub body_text: String,
    pub raw_rfc822: String,
    pub seen: bool,
    pub deleted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
struct MailboxFile {
    next_uid: u64,
    messages: Vec<MailMessage>,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct ActiveMailPorts {
    pub smtp: Vec<u16>,
    pub pop3: Vec<u16>,
    pub imap: Vec<u16>,
}

pub struct MailStore {
    self_weak: Weak<MailStore>,
    bots: Option<Arc<crate::bots::BotService>>,
    mailbox_append_lock: Mutex<()>,
    mail_dir: PathBuf,
    accounts: RwLock<HashMap<String, MailAccount>>,
    sessions: RwLock<HashMap<String, String>>, // webmail session_token -> email
    pub active_ports: RwLock<ActiveMailPorts>,
}

impl MailStore {
    pub fn new(data_dir: &Path) -> Result<Arc<Self>> {
        Self::new_with_bots(data_dir, None)
    }

    pub fn new_with_bots(data_dir: &Path, bots: Option<Arc<crate::bots::BotService>>) -> Result<Arc<Self>> {
        let mail_dir = data_dir.join("mail");
        std::fs::create_dir_all(mail_dir.join("boxes"))?;
        let acc_path = mail_dir.join("accounts.json");
        let accounts: HashMap<String, MailAccount> = if acc_path.exists() {
            std::fs::read_to_string(&acc_path)
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default()
        } else {
            HashMap::new()
        };

        Ok(Arc::new_cyclic(|weak| Self {
            self_weak: weak.clone(),
            bots,
            mailbox_append_lock: Mutex::new(()),
            mail_dir,
            accounts: RwLock::new(accounts),
            sessions: RwLock::new(HashMap::new()),
            active_ports: RwLock::new(ActiveMailPorts::default()),
        }))
    }

    pub async fn register_account(
        &self,
        raw_username: &str,
        provider: MailProvider,
        password: &str,
        full_name: &str,
    ) -> Result<MailAccount> {
        let user_part = raw_username
            .trim()
            .split('@')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let clean_user: String = user_part
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
            .take(32)
            .collect();

        if clean_user.len() < 2 {
            bail!("Screen Name / Member ID must be at least 2 alphanumeric characters.");
        }
        if password.len() < 3 {
            bail!("Password must be at least 3 characters.");
        }

        let domain = provider.primary_domain().to_string();
        let email = format!("{clean_user}@{domain}");
        if let Some(bots) = &self.bots {
            if bots.get(&email).await.is_some() { bail!("This address is reserved for a bot"); }
        }

        {
            let map = self.accounts.read().await;
            if map.contains_key(&email) {
                bail!("The address {email} is already registered! Sign in or pick another handle.");
            }
        }

        let salt = make_hex_token(&email, now_unix_nanos());
        let password_hash = hash_password(&salt, password);
        let disp_name = if full_name.trim().is_empty() {
            clean_user.clone()
        } else {
            full_name.trim().chars().take(48).collect()
        };

        let acc = MailAccount {
            email: email.clone(),
            username: clean_user,
            domain,
            full_name: disp_name.clone(),
            provider,
            salt,
            password_hash,
            created_date: "1998-11-28".to_string(),
            messenger_contacts: Vec::new(),
            messenger_contact_names: HashMap::new(),
            messenger_groups: HashMap::new(),
            messenger_contact_groups: HashMap::new(),
        };

        {
            let mut map = self.accounts.write().await;
            map.insert(email.clone(), acc.clone());
            let json = serde_json::to_string_pretty(&*map)?;
            tokio::fs::write(self.mail_dir.join("accounts.json"), json).await?;
        }

        // Derive a legacy AIM verifier from the password while it is available.
        // This does not alter the salted webmail hash or prevent signup on I/O failure.
        if let Some(data)=self.mail_dir.parent() {
            if let Err(error)=crate::aim_auth::store_shared(data,&acc.email,password,&acc.salt,&acc.password_hash) {
                tracing::warn!(%error,"AIM account synchronization failed");
            }
            if let Err(error)=crate::xfire_auth::store_shared_for_email(data,&acc.email,password,&acc.salt,&acc.password_hash) {
                tracing::warn!(%error,"Xfire account synchronization failed");
            }
        }

        // Deposit authentic 1998 Welcome E-mail!
        let ports = self.active_ports.read().await.clone();
        let smtp_p = ports.smtp.first().copied().unwrap_or(2525);
        let pop_p = ports.pop3.first().copied().unwrap_or(1110);
        let imap_p = ports.imap.first().copied().unwrap_or(1143);

        let (welcome_from, welcome_subj, welcome_body) = match provider {
            MailProvider::Hotmail => (
                "MSN Hotmail Staff <staff@hotmail.com>",
                "Welcome to MSN Hotmail -- The World's FREE Web-Based E-Mail!",
                format!(
                    "Dear {disp_name} ({email}),\r\n\r\n\
Welcome to MSN Hotmail! Your new free e-mail address {email} is active immediately\r\n\
both on the World Wide Web (http://www.hotmail.com/) and in desktop mail programs\r\n\
such as Outlook Express, Microsoft Outlook 98, Netscape Messenger, and Eudora!\r\n\r\n\
=== DESKTOP MAIL CLIENT SETTINGS ===\r\n\
  Account / Login : {email}\r\n\
  SMTP Server     : <RetroWeb-Host-IP> (Port {smtp_p})\r\n\
  POP3 Server     : <RetroWeb-Host-IP> (Port {pop_p})\r\n\
  IMAP4 Server    : <RetroWeb-Host-IP> (Port {imap_p})\r\n\r\n\
Tip: Send a test message to echo@hotmail.com or to any @aol.com / @prodigy.net\r\n\
member on your RetroWeb server!\r\n\r\n\
Sincerely,\r\n\
The MSN Hotmail Member Services Team\r\n\
______________________________________________________\r\n\
Get Your Private, Free Email at http://www.hotmail.com\r\n"
                ),
            ),
            MailProvider::Aol => (
                "Steve Case <SteveCase@aol.com>",
                "Welcome to America Online & AOL NetMail!",
                format!(
                    "Greetings {disp_name}!\r\n\r\n\
You've Got Mail! Your America Online Screen Name ({email}) is now live on\r\n\
AOL NetMail (AOL Keyword: MAIL or http://www.aol.com/netmail) as well as\r\n\
standard Internet SMTP, POP3, and IMAP4 mail clients!\r\n\r\n\
=== AOL INTERNET MAIL CONFIGURATION ===\r\n\
  Screen Name / Login : {email}\r\n\
  Outgoing SMTP Port  : {smtp_p}\r\n\
  Incoming POP3 Port  : {pop_p}\r\n\
  Incoming IMAP4 Port : {imap_p}\r\n\r\n\
Try sending an instant test letter to echo@aol.com!\r\n\r\n\
See you online,\r\n\
Steve Case\r\n\
Chairman & CEO, America Online, Inc.\r\n"
                ),
            ),
            MailProvider::Prodigy => (
                "Prodigy Member Desk <welcome@prodigy.net>",
                "Welcome to Prodigy Internet Personal Mail!",
                format!(
                    "Hello {disp_name} ({email}),\r\n\r\n\
Welcome aboard Prodigy Internet -- PC Magazine's Editors' Choice ISP!\r\n\
Your Prodigy mailbox is ready on the Web at http://www.prodigy.com/mail\r\n\
and via Netscape Communicator, Eudora Light, or Outlook Express:\r\n\r\n\
  User Name   : {email}\r\n\
  SMTP Port   : {smtp_p}\r\n\
  POP3 Port   : {pop_p}\r\n\
  IMAP4 Port  : {imap_p}\r\n\r\n\
Send a test memo anytime to echo@prodigy.net!\r\n\r\n\
-- Prodigy Internet Member Services (White Plains, NY)\r\n"
                ),
            ),
            MailProvider::Yahoo => (
                "The Yahoo! Mail Team <mail-feedback@yahoo.com>",
                "Welcome to Yahoo! Mail - The best web-based e-mail!",
                format!(
                    "Hi {disp_name},\r\n\r\n\
Welcome to Yahoo! Mail! Your address {email} is ready to use right away, both \
from any web browser (http://mail.yahoo.com/) and from ordinary mail programs:\r\n\r\n\
=== DESKTOP MAIL CLIENT SETTINGS ===\r\n\
  Account / Login : {email}\r\n\
  POP3 Server     : <RetroWeb-Host-IP> (Port {pop_p})\r\n\
  SMTP Server     : <RetroWeb-Host-IP> (Port {smtp_p})\r\n\
  IMAP4 Server    : <RetroWeb-Host-IP> (Port {imap_p})\r\n\r\n\
You have 100 MB of storage and a 10 MB message limit. Send yourself a test letter \
from the web mailbox!\r\n\r\n\
The Yahoo! Mail Team\r\n\r\n\
Do not respond to e-mail asking for your password. Yahoo! will never ask for \
it by e-mail.\r\n"
                ),
            ),
            MailProvider::MindSpring => (
                "Charles Brewer <support@mindspring.com>",
                "Welcome to MindSpring PostOffice!",
                format!(
                    "Welcome {disp_name} ({email}),\r\n\r\n\
Thank you for joining MindSpring! Configure Eudora or Outlook Express with:\r\n\
  Login : {email} | SMTP: {smtp_p} | POP3: {pop_p} | IMAP4: {imap_p}\r\n"
                ),
            ),
        };

        self.deliver_message(
            welcome_from,
            std::slice::from_ref(&email),
            welcome_subj,
            &welcome_body,
            None,
            false,
        )
        .await?;

        Ok(acc)
    }

    pub async fn authenticate(
        &self,
        login_raw: &str,
        password: &str,
        default_provider: Option<MailProvider>,
    ) -> Option<MailAccount> {
        let login = login_raw.trim().to_ascii_lowercase();
        if login.is_empty() {
            return None;
        }
        let map = self.accounts.read().await;

        let candidate = if login.contains('@') {
            // Normalize prodigy.com -> prodigy.net alias if needed
            if let Some(found) = map.get(&login) {
                Some(found.clone())
            } else if let Some((u, "prodigy.com")) = login.split_once('@') {
                map.get(&format!("{u}@prodigy.net")).cloned()
            } else if let Some((u, "aim.com")) = login.split_once('@') {
                // Do not make an existing AIM bot address impersonate AOL mail.
                if let Some(bots)=&self.bots {if bots.get(&login).await.is_some(){None}else{map.get(&format!("{u}@aol.com")).cloned()}}else{map.get(&format!("{u}@aol.com")).cloned()}
            } else {
                None
            }
        } else if let Some(prov) = default_provider {
            let scoped = format!("{login}@{}", prov.primary_domain());
            map.get(&scoped)
                .cloned()
                .or_else(|| map.values().find(|a| a.username == login).cloned())
        } else {
            map.values().find(|a| a.username == login).cloned()
        }?;

        let expected = hash_password(&candidate.salt, password);
        if expected == candidate.password_hash {
            drop(map);
            // Existing accounts get their AIM verifier on the next successful
            // mail/Passport sign-in, with no separate enrolment or password.
            if let Some(data)=self.mail_dir.parent() {
                if let Err(error)=crate::aim_auth::store_shared(data,&candidate.email,password,&candidate.salt,&candidate.password_hash) {
                    tracing::warn!(%error,"AIM account synchronization failed");
                }
                if let Err(error)=crate::xfire_auth::store_shared_for_email(data,&candidate.email,password,&candidate.salt,&candidate.password_hash) {
                    tracing::warn!(%error,"Xfire account synchronization failed");
                }
            }
            Some(candidate)
        } else {
            None
        }
    }

    pub async fn create_web_session(&self, email: &str) -> String {
        let tok = make_hex_token(email, now_unix_nanos());
        self.sessions
            .write()
            .await
            .insert(tok.clone(), email.to_ascii_lowercase());
        tok
    }

    pub async fn get_account_by_session(&self, token: &str) -> Option<MailAccount> {
        let email = self.sessions.read().await.get(token)?.clone();
        self.accounts.read().await.get(&email).cloned()
    }

    pub async fn destroy_web_session(&self, token: &str) {
        self.sessions.write().await.remove(token);
    }

    pub(crate) async fn aim_account_emails(&self) -> Vec<String> {
        self.accounts.read().await.keys().cloned().collect()
    }

    pub(crate) async fn aim_account_salt(&self, email:&str) -> Option<String> {
        self.accounts.read().await.get(email).map(|account|account.salt.clone())
    }
    pub(crate) async fn aim_account_auth_state(&self,email:&str)->Option<(String,String)> {
        self.accounts.read().await.get(email).map(|a|(a.salt.clone(),a.password_hash.clone()))
    }

    pub async fn list_accounts_summary(&self) -> Vec<PublicAccountSummary> {
        let accs: Vec<MailAccount> = self.accounts.read().await.values().cloned().collect();
        let mut out = Vec::new();
        for a in accs {
            let box_data = self.load_mailbox(&a.email).await;
            let inbox_msgs: Vec<_> = box_data
                .messages
                .iter()
                .filter(|m| m.folder.eq_ignore_ascii_case("INBOX") && !m.deleted)
                .collect();
            let unread = inbox_msgs.iter().filter(|m| !m.seen).count();
            out.push(PublicAccountSummary {
                email: a.email,
                full_name: a.full_name,
                provider: a.provider,
                created_date: a.created_date,
                inbox_count: inbox_msgs.len(),
                unread_count: unread,
            });
        }
        out.sort_by(|a, b| a.email.cmp(&b.email));
        out
    }

    pub async fn list_folder_messages(&self, email: &str, folder: &str) -> Vec<MailMessage> {
        let box_data = self.load_mailbox(email).await;
        box_data
            .messages
            .into_iter()
            .filter(|m| m.folder.eq_ignore_ascii_case(folder) && !m.deleted)
            .collect()
    }

    pub async fn get_message_and_mark_seen(&self, email: &str, uid: u64) -> Option<MailMessage> {
        let _guard = self.mailbox_append_lock.lock().await;
        let mut box_data = self.load_mailbox(email).await;
        let mut found = None;
        for m in &mut box_data.messages {
            if m.uid == uid && !m.deleted {
                m.seen = true;
                found = Some(m.clone());
                break;
            }
        }
        if found.is_some() {
            let _ = self.save_mailbox(email, &box_data).await;
        }
        found
    }

    /// Apply a webmail batch action atomically and only to selected messages in
    /// the displayed folder. Unknown actions and destination folders are rejected.
    pub async fn apply_webmail_selection(
        &self, email: &str, folder: &str, ids: &[u64], operation: &str, target: &str,
    ) -> Result<usize> {
        let destination = match operation {
            "Delete" => "Trash",
            "Junk" => "Junk",
            "Move" if ["INBOX", "Sent", "Drafts", "Junk", "Trash"].iter().any(|f| f.eq_ignore_ascii_case(target)) => target,
            "Mark as Unread" => "",
            _ => anyhow::bail!("invalid mail action"),
        };
        let _guard = self.mailbox_append_lock.lock().await;
        let mut box_data = self.load_mailbox(email).await;
        let mut changed = 0usize;
        for m in &mut box_data.messages {
            if m.deleted || !m.folder.eq_ignore_ascii_case(folder) || !ids.contains(&m.uid) { continue; }
            if operation == "Mark as Unread" {
                if m.seen { m.seen = false; changed += 1; }
            } else if operation == "Delete" && m.folder.eq_ignore_ascii_case("Trash") {
                m.deleted = true; changed += 1;
            } else if !m.folder.eq_ignore_ascii_case(destination) {
                m.folder = destination.to_string(); changed += 1;
            }
        }
        if changed > 0 {
            box_data.messages.retain(|m| !m.deleted);
            self.save_mailbox(email, &box_data).await?;
        }
        Ok(changed)
    }

    pub async fn move_or_delete_message(
        &self,
        email: &str,
        uid: u64,
        target_folder: &str,
    ) -> Result<()> {
        let _guard = self.mailbox_append_lock.lock().await;
        let mut box_data = self.load_mailbox(email).await;
        for m in &mut box_data.messages {
            if m.uid == uid {
                if target_folder.eq_ignore_ascii_case("DELETE_PERMANENT")
                    || (m.folder.eq_ignore_ascii_case("Trash")
                        && target_folder.eq_ignore_ascii_case("Trash"))
                {
                    m.deleted = true;
                } else {
                    m.folder = target_folder.to_string();
                }
                break;
            }
        }
        box_data.messages.retain(|m| !m.deleted);
        self.save_mailbox(email, &box_data).await
    }

    /// Deliver an e-mail across any local accounts (`@hotmail.com`, `@aol.com`, `@prodigy.net`, `@mindspring.com`),
    /// optionally saving a copy in the sender's `Sent` folder and triggering `echo@...` auto-replies!
    pub async fn deliver_message(
        &self,
        from_header: &str,
        recipients: &[String],
        subject: &str,
        body_text: &str,
        raw_rfc822_override: Option<String>,
        save_to_sender_sent: bool,
    ) -> Result<usize> {
        let sender_addr = extract_bare_email(from_header);
        let to_joined = recipients.join(", ");
        let subj_clean = if subject.trim().is_empty() {
            "(No Subject)"
        } else {
            subject.trim()
        };

        let (date_rfc, date_short, internal_date) = current_mail_dates();
        let msg_id = format!(
            "<{}@retroweb.org>",
            make_hex_token(&sender_addr, now_unix_nanos())
        );

        let raw_rfc822 = raw_rfc822_override.unwrap_or_else(|| {
            format!(
                "From: {from_header}\r\n\
To: {to_joined}\r\n\
Subject: {subj_clean}\r\n\
Date: {date_rfc}\r\n\
Message-ID: {msg_id}\r\n\
MIME-Version: 1.0\r\n\
Content-Type: text/plain; charset=\"iso-8859-1\"\r\n\
X-Mailer: RetroWeb Mail Gateway {version}\r\n\r\n\
{}\r\n",
                normalize_crlf(body_text),
                version = env!("CARGO_PKG_VERSION"),
            )
        });

        if save_to_sender_sent && self.account_exists(&sender_addr).await {
            let _ = self
                .append_to_mailbox(
                    &sender_addr,
                    "Sent",
                    from_header,
                    &to_joined,
                    subj_clean,
                    &date_rfc,
                    &date_short,
                    &internal_date,
                    body_text,
                    &raw_rfc822,
                    true,
                )
                .await;
        }

        let mut delivered = 0usize;
        let mut seen_rcpts = HashSet::new();

        for raw_rcpt in recipients {
            let mut rcpt = normalize_recipient_alias(&extract_bare_email(raw_rcpt));
            // Resolve AIM to AOL only when no exact AIM identity exists.
            // Old installations may have configured @aim.com bot addresses.
            if let Some((u,"aim.com"))=rcpt.split_once('@') {
                let exact_account=self.accounts.read().await.contains_key(&rcpt);
                let exact_bot=if let Some(bots)=&self.bots {bots.get(&rcpt).await.is_some()} else {false};
                if !exact_account && !exact_bot {let alternate=format!("{u}@aol.com");
                    let account=self.accounts.read().await.contains_key(&alternate);
                    let bot=if let Some(bots)=&self.bots {bots.get(&alternate).await.is_some()} else {false};
                    if account || bot {rcpt=alternate;}
                }
            }
            if !seen_rcpts.insert(rcpt.clone()) {
                continue;
            }

            // Only local senders receive bot replies; never auto-reply to another
            // configured bot or an unregistered sender (avoids reply loops).
            if let Some(bots) = &self.bots {
                if bots.get(&rcpt).await.is_some() {
                    if self.account_exists(&sender_addr).await && bots.get(&sender_addr).await.is_none() {
                        if let Some(store) = self.self_weak.upgrade() {
                            let bots = bots.clone();
                            let bot = rcpt.clone();
                            let sender = sender_addr.clone();
                            let subject = subj_clean.to_string();
                            let prompt = format!("Subject: {subject}\n\n{body_text}");
                            tokio::spawn(async move {
                                let text = match bots.reply(&bot, &sender, "email", &prompt).await {
                                    Ok(text) => text,
                                    Err(error) => {
                                        warn!(%error, "bot email generation failed");
                                        crate::bots::UNAVAILABLE_REPLY.to_string()
                                    }
                                };
                                        let (date, short, internal) = current_mail_dates();
                                        let reply_subject = if subject.to_ascii_lowercase().starts_with("re:") { subject } else { format!("Re: {subject}") };
                                        let safe_subject = reply_subject.replace(['\r', '\n'], " ");
                                        let raw = format!("From: {bot}\r\nTo: {sender}\r\nSubject: {safe_subject}\r\nDate: {date}\r\nMIME-Version: 1.0\r\nContent-Type: text/plain; charset=UTF-8\r\nContent-Transfer-Encoding: 8bit\r\nAuto-Submitted: auto-replied\r\n\r\n{}\r\n", normalize_crlf(&text));
                                        if let Err(error) = store.append_to_mailbox(&sender, "INBOX", &bot, &sender, &safe_subject, &date, &short, &internal, &text, &raw, false).await {
                                            warn!(%error, "could not deliver bot email reply");
                                        }
                            });
                        }
                        delivered += 1;
                    }
                    continue;
                }
            }

            // Built-in Echo / Postmaster test bots!
            if rcpt.starts_with("echo@") || rcpt.starts_with("postmaster@") {
                if self.account_exists(&sender_addr).await {
                    let reply_subj = format!("Re: {subj_clean}");
                    let reply_body = format!(
                        "Automated 1998 RetroWeb Mail Echo Reply from <{rcpt}>!\r\n\
Your SMTP / Webmail message was received loud and clear.\r\n\r\n\
--- Original Message ---\r\n\
From: {from_header}\r\n\
Subject: {subj_clean}\r\n\r\n\
{body_text}\r\n"
                    );
                    let reply_raw = format!(
                        "From: Mail Echo Bot <{rcpt}>\r\n\
To: {sender_addr}\r\n\
Subject: {reply_subj}\r\n\
Date: {date_rfc}\r\n\
MIME-Version: 1.0\r\n\
Content-Type: text/plain; charset=\"iso-8859-1\"\r\n\r\n\
{}",
                        normalize_crlf(&reply_body)
                    );
                    self.append_to_mailbox(
                        &sender_addr,
                        "INBOX",
                        &format!("Mail Echo Bot <{rcpt}>"),
                        &sender_addr,
                        &reply_subj,
                        &date_rfc,
                        &date_short,
                        &internal_date,
                        &reply_body,
                        &reply_raw,
                        false,
                    )
                    .await?;
                    delivered += 1;
                }
                continue;
            }

            if self.account_exists(&rcpt).await {
                self.append_to_mailbox(
                    &rcpt,
                    "INBOX",
                    from_header,
                    &to_joined,
                    subj_clean,
                    &date_rfc,
                    &date_short,
                    &internal_date,
                    body_text,
                    &raw_rfc822,
                    false,
                )
                .await?;
                delivered += 1;
            }
        }

        Ok(delivered)
    }

    pub async fn account_exists(&self, email: &str) -> bool {
        let norm = normalize_recipient_alias(email);
        self.accounts.read().await.contains_key(&norm)
    }

    /// Persist the display name and contact list used by Messenger for this account.
    pub async fn update_messenger_profile(
        &self,
        email: &str,
        nickname: Option<&str>,
        add_contact: Option<&str>,
    ) -> Result<()> {
        let normalized = normalize_recipient_alias(email);
        let mut accounts = self.accounts.write().await;
        let Some(account) = accounts.get_mut(&normalized) else {
            bail!("Messenger profile account not found");
        };
        if let Some(name) = nickname {
            account.full_name = name.trim().chars().take(48).collect();
        }
        if let Some(contact) = add_contact {
            let contact = normalize_recipient_alias(contact);
            if !account
                .messenger_contacts
                .iter()
                .any(|item| item == &contact)
            {
                account.messenger_contacts.push(contact.clone());
            }
            account
                .messenger_contact_names
                .entry(contact.clone())
                .or_insert(contact);
        }
        let json = serde_json::to_string_pretty(&*accounts)?;
        tokio::fs::write(self.mail_dir.join("accounts.json"), json).await?;
        Ok(())
    }

    pub async fn messenger_contacts(&self, email: &str) -> Vec<String> {
        let normalized = normalize_recipient_alias(email);
        self.accounts
            .read()
            .await
            .get(&normalized)
            .map(|account| account.messenger_contacts.clone())
            .unwrap_or_default()
    }

    pub async fn messenger_contact_name(&self, owner: &str, contact: &str) -> Option<String> {
        let owner = normalize_recipient_alias(owner);
        let contact = normalize_recipient_alias(contact);
        self.accounts
            .read()
            .await
            .get(&owner)
            .and_then(|account| account.messenger_contact_names.get(&contact).cloned())
    }

    pub async fn rename_messenger_contact(
        &self,
        owner: &str,
        contact: &str,
        name: &str,
    ) -> Result<()> {
        let owner = normalize_recipient_alias(owner);
        let contact = normalize_recipient_alias(contact);
        let mut accounts = self.accounts.write().await;
        let Some(account) = accounts.get_mut(&owner) else {
            bail!("Messenger profile account not found");
        };
        if !account
            .messenger_contacts
            .iter()
            .any(|item| item == &contact)
        {
            bail!("Messenger contact is not on the forward list");
        }
        account
            .messenger_contact_names
            .insert(contact, name.trim().chars().take(48).collect());
        let json = serde_json::to_string_pretty(&*accounts)?;
        tokio::fs::write(self.mail_dir.join("accounts.json"), json).await?;
        Ok(())
    }

    pub async fn remove_messenger_contact(&self, owner: &str, contact: &str) -> Result<()> {
        let owner = normalize_recipient_alias(owner);
        let contact = normalize_recipient_alias(contact);
        let mut accounts = self.accounts.write().await;
        let Some(account) = accounts.get_mut(&owner) else {
            bail!("Messenger profile account not found");
        };
        account.messenger_contacts.retain(|item| item != &contact);
        account.messenger_contact_names.remove(&contact);
        account.messenger_contact_groups.remove(&contact);
        let json = serde_json::to_string_pretty(&*accounts)?;
        tokio::fs::write(self.mail_dir.join("accounts.json"), json).await?;
        Ok(())
    }

    pub async fn messenger_group_snapshot(&self, owner: &str) -> (HashMap<String, String>, HashMap<String, Vec<String>>) {
        let accounts = self.accounts.read().await;
        match accounts.get(&normalize_recipient_alias(owner)) {
            Some(account) => (account.messenger_groups.clone(), account.messenger_contact_groups.clone()),
            None => (HashMap::new(), HashMap::new()),
        }
    }

    // All updates run under the same account lock, so IDs and assignments are not raced.
    pub async fn messenger_group_update(&self, owner: &str, action: &str, id: &str, value: &str) -> std::result::Result<String, u16> {
        let mut accounts = self.accounts.write().await;
        let account = accounts.get_mut(&normalize_recipient_alias(owner)).ok_or(911u16)?;
        let result = match action {
            "add" | "rename" => {
                let name = value.trim();
                if name.is_empty() || name.chars().count() > 61 { return Err(229); }
                if account.messenger_groups.iter().any(|(other_id, other)| other == name && other_id != id) { return Err(228); }
                if action == "add" {
                    let n = (1u32..).find(|n| !account.messenger_groups.contains_key(&n.to_string())).ok_or(500u16)?;
                    let id = n.to_string();
                    account.messenger_groups.insert(id.clone(), name.to_owned());
                    id
                } else {
                    if !account.messenger_groups.contains_key(id) { return Err(224); }
                    account.messenger_groups.insert(id.to_owned(), name.to_owned());
                    id.to_owned()
                }
            }
            "remove" => {
                if id == "0" { return Err(230); }
                if account.messenger_groups.remove(id).is_none() { return Err(224); }
                for groups in account.messenger_contact_groups.values_mut() { groups.retain(|item| item != id); }
                id.to_owned()
            }
            "assign" | "unassign" => {
                if id != "0" && !account.messenger_groups.contains_key(id) { return Err(224); }
                let contact = normalize_recipient_alias(value);
                if !account.messenger_contacts.contains(&contact) { return Err(205); }
                let groups = account.messenger_contact_groups.entry(contact).or_default();
                if action == "assign" && id != "0" && !groups.iter().any(|g| g == id) { groups.push(id.to_owned()); }
                if action == "unassign" { groups.retain(|g| g != id); }
                id.to_owned()
            }
            _ => return Err(201),
        };
        let json = serde_json::to_string_pretty(&*accounts).map_err(|_| 500u16)?;
        tokio::fs::write(self.mail_dir.join("accounts.json"), json).await.map_err(|_| 500u16)?;
        Ok(result)
    }

    #[allow(clippy::too_many_arguments)]
    async fn append_to_mailbox(
        &self,
        email: &str,
        folder: &str,
        from: &str,
        to: &str,
        subject: &str,
        date_rfc2822: &str,
        date_short: &str,
        internal_date: &str,
        body_text: &str,
        raw_rfc822: &str,
        seen: bool,
    ) -> Result<u64> {
        let _guard = self.mailbox_append_lock.lock().await;
        let norm = normalize_recipient_alias(email);
        let mut box_data = self.load_mailbox(&norm).await;
        if box_data.next_uid == 0 {
            box_data.next_uid = 1;
        }
        let uid = box_data.next_uid;
        box_data.next_uid += 1;

        box_data.messages.push(MailMessage {
            uid,
            folder: folder.to_string(),
            from: from.to_string(),
            to: to.to_string(),
            subject: subject.to_string(),
            date_rfc2822: date_rfc2822.to_string(),
            date_short: date_short.to_string(),
            internal_date: internal_date.to_string(),
            body_text: body_text.to_string(),
            raw_rfc822: raw_rfc822.to_string(),
            seen,
            deleted: false,
        });

        self.save_mailbox(&norm, &box_data).await?;
        Ok(uid)
    }

    async fn load_mailbox(&self, email: &str) -> MailboxFile {
        let path = self.mailbox_path(email);
        tokio::fs::read_to_string(&path)
            .await
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    async fn save_mailbox(&self, email: &str, data: &MailboxFile) -> Result<()> {
        let path = self.mailbox_path(email);
        let json = serde_json::to_string_pretty(data)?;
        let temp = path.with_extension("json.tmp");
        tokio::fs::write(&temp, json).await?;
        tokio::fs::rename(&temp, &path).await?;
        Ok(())
    }

    fn mailbox_path(&self, email: &str) -> PathBuf {
        let clean: String = normalize_recipient_alias(email)
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '@' | '.' | '_' | '-') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        self.mail_dir.join("boxes").join(format!("{clean}.json"))
    }
}

/// Spawn SMTP, POP3, and IMAP4rev1 servers!
/// Binds configured ports (`2525`, `1110`, `1143`) AND opportunistically binds standard ports
/// (`25`, `110`, `143`) when permitted by the OS (such as on Windows or root).
pub async fn spawn_mail_servers(
    store: Arc<MailStore>,
    smtp_listen: &str,
    pop3_listen: &str,
    imap_listen: &str,
    try_standard_ports: bool,
) {
    let mut active = ActiveMailPorts::default();

    // 1. SMTP Listeners
    let mut smtp_addrs = vec![smtp_listen.to_string()];
    if try_standard_ports && !smtp_listen.ends_with(":25") {
        smtp_addrs.insert(0, "0.0.0.0:25".to_string());
    }
    for addr in smtp_addrs {
        if let Ok(listener) = TcpListener::bind(&addr).await {
            if let Ok(local) = listener.local_addr() {
                active.smtp.push(local.port());
                info!("Mail SMTP server listening on {}", local);
            }
            let st = store.clone();
            tokio::spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    let s = st.clone();
                    tokio::spawn(async move {
                        let _ = handle_smtp_session(stream, s).await;
                    });
                }
            });
        }
    }

    // 2. POP3 Listeners
    let mut pop3_addrs = vec![pop3_listen.to_string()];
    if try_standard_ports && !pop3_listen.ends_with(":110") {
        pop3_addrs.insert(0, "0.0.0.0:110".to_string());
    }
    for addr in pop3_addrs {
        if let Ok(listener) = TcpListener::bind(&addr).await {
            if let Ok(local) = listener.local_addr() {
                active.pop3.push(local.port());
                info!("Mail POP3 server listening on {}", local);
            }
            let st = store.clone();
            tokio::spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    let s = st.clone();
                    tokio::spawn(async move {
                        let _ = handle_pop3_session(stream, s).await;
                    });
                }
            });
        }
    }

    // 3. IMAP4rev1 Listeners
    let mut imap_addrs = vec![imap_listen.to_string()];
    if try_standard_ports && !imap_listen.ends_with(":143") {
        imap_addrs.insert(0, "0.0.0.0:143".to_string());
    }
    for addr in imap_addrs {
        if let Ok(listener) = TcpListener::bind(&addr).await {
            if let Ok(local) = listener.local_addr() {
                active.imap.push(local.port());
                info!("Mail IMAP4rev1 server listening on {}", local);
            }
            let st = store.clone();
            tokio::spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    let s = st.clone();
                    tokio::spawn(async move {
                        let _ = handle_imap_session(stream, s).await;
                    });
                }
            });
        }
    }

    *store.active_ports.write().await = active;
}

// ═════════════════════════════════════════════════════════════════════════════
// 1. ESMTP SERVER (RFC 2821 + RFC 4954 AUTH PLAIN / AUTH LOGIN)
// ═════════════════════════════════════════════════════════════════════════════

async fn handle_smtp_session(stream: TcpStream, store: Arc<MailStore>) -> Result<()> {
    let (reader, mut writer) = stream.into_split();
    let mut lines = BufReader::new(reader);
    writer
        .write_all(b"220 mail.retroweb.org ESMTP RetroWeb (Prodigy/AOL/Hotmail) Ready\r\n")
        .await?;

    let mut authed_email: Option<String> = None;
    let mut mail_from = String::new();
    let mut rcpt_to: Vec<String> = Vec::new();
    let mut line = String::new();

    loop {
        line.clear();
        let n =
            tokio::time::timeout(Duration::from_secs(120), lines.read_line(&mut line)).await??;
        if n == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        let (cmd, arg) = split_cmd(trimmed);
        let cmd_up = cmd.to_ascii_uppercase();

        match cmd_up.as_str() {
            "EHLO" => {
                writer
                    .write_all(
                        b"250-mail.retroweb.org Hello\r\n\
250-AUTH PLAIN LOGIN\r\n\
250-AUTH=PLAIN LOGIN\r\n\
250-8BITMIME\r\n\
250 SIZE 10485760\r\n",
                    )
                    .await?;
            }
            "HELO" => {
                writer.write_all(b"250 mail.retroweb.org Hello\r\n").await?;
            }
            "AUTH" => {
                let (mech, initial) = split_cmd(arg);
                match mech.to_ascii_uppercase().as_str() {
                    "PLAIN" => {
                        let b64_tok = if initial.is_empty() {
                            writer.write_all(b"334 \r\n").await?;
                            let mut resp = String::new();
                            lines.read_line(&mut resp).await?;
                            resp.trim().to_string()
                        } else {
                            initial.trim().to_string()
                        };
                        if let Some((user, pass)) = decode_sasl_plain(&b64_tok) {
                            if let Some(acc) = store.authenticate(&user, &pass, None).await {
                                authed_email = Some(acc.email);
                                writer
                                    .write_all(b"235 2.7.0 Authentication successful\r\n")
                                    .await?;
                            } else {
                                writer
                                    .write_all(b"535 5.7.8 Authentication credentials invalid\r\n")
                                    .await?;
                            }
                        } else {
                            writer.write_all(b"501 Invalid base64\r\n").await?;
                        }
                    }
                    "LOGIN" => {
                        let user_b64 = if initial.is_empty() {
                            writer.write_all(b"334 VXNlcm5hbWU6\r\n").await?;
                            let mut u = String::new();
                            lines.read_line(&mut u).await?;
                            u.trim().to_string()
                        } else {
                            initial.trim().to_string()
                        };
                        writer.write_all(b"334 UGFzc3dvcmQ6\r\n").await?;
                        let mut pass_b64 = String::new();
                        lines.read_line(&mut pass_b64).await?;

                        let user = decode_b64_utf8(&user_b64);
                        let pass = decode_b64_utf8(pass_b64.trim());
                        if let Some(acc) = store.authenticate(&user, &pass, None).await {
                            authed_email = Some(acc.email);
                            writer
                                .write_all(b"235 2.7.0 Authentication successful\r\n")
                                .await?;
                        } else {
                            writer
                                .write_all(b"535 5.7.8 Authentication credentials invalid\r\n")
                                .await?;
                        }
                    }
                    _ => {
                        writer
                            .write_all(b"504 Unrecognized authentication type\r\n")
                            .await?;
                    }
                }
            }
            "MAIL" => {
                mail_from = extract_angle_addr(arg);
                rcpt_to.clear();
                writer.write_all(b"250 2.1.0 Sender OK\r\n").await?;
            }
            "RCPT" => {
                let addr = extract_angle_addr(arg);
                if addr.is_empty() {
                    writer
                        .write_all(b"501 Syntax error in recipient\r\n")
                        .await?;
                } else {
                    rcpt_to.push(addr);
                    writer.write_all(b"250 2.1.5 Recipient OK\r\n").await?;
                }
            }
            "DATA" => {
                if rcpt_to.is_empty() {
                    writer.write_all(b"503 Need RCPT TO first\r\n").await?;
                    continue;
                }
                writer
                    .write_all(b"354 End data with <CR><LF>.<CR><LF>\r\n")
                    .await?;
                let mut raw_data = String::new();
                loop {
                    let mut dline = String::new();
                    let dn = lines.read_line(&mut dline).await?;
                    if dn == 0 {
                        break;
                    }
                    let stripped = dline.trim_end_matches(['\r', '\n']);
                    if stripped == "." {
                        break;
                    }
                    let unstuffed = stripped.strip_prefix('.').unwrap_or(stripped);
                    raw_data.push_str(unstuffed);
                    raw_data.push_str("\r\n");
                    if raw_data.len() > 10 * 1024 * 1024 {
                        break;
                    }
                }

                let parsed = parse_rfc822_message(&raw_data);
                let effective_from = if !parsed.from.is_empty() {
                    parsed.from
                } else if let Some(ref a) = authed_email {
                    a.clone()
                } else {
                    mail_from.clone()
                };

                match store
                    .deliver_message(
                        &effective_from,
                        &rcpt_to,
                        &parsed.subject,
                        &parsed.body_text,
                        Some(raw_data),
                        authed_email.is_some() || !mail_from.is_empty(),
                    )
                    .await
                {
                    Ok(cnt) => {
                        writer
                            .write_all(
                                format!("250 2.0.0 Queued & delivered ({cnt} local mailboxes)\r\n")
                                    .as_bytes(),
                            )
                            .await?;
                    }
                    Err(e) => {
                        warn!("SMTP delivery error: {e}");
                        writer.write_all(b"451 Temporary local error\r\n").await?;
                    }
                }
                mail_from.clear();
                rcpt_to.clear();
            }
            "RSET" => {
                mail_from.clear();
                rcpt_to.clear();
                writer.write_all(b"250 OK\r\n").await?;
            }
            "NOOP" | "VRFY" => {
                writer.write_all(b"250 OK\r\n").await?;
            }
            "QUIT" => {
                writer
                    .write_all(b"221 2.0.0 mail.retroweb.org closing connection\r\n")
                    .await?;
                break;
            }
            _ => {
                writer.write_all(b"502 Command not implemented\r\n").await?;
            }
        }
    }
    Ok(())
}

// ═════════════════════════════════════════════════════════════════════════════
// 2. POP3 SERVER (RFC 1939)
// ═════════════════════════════════════════════════════════════════════════════

async fn handle_pop3_session(stream: TcpStream, store: Arc<MailStore>) -> Result<()> {
    let (reader, mut writer) = stream.into_split();
    let mut lines = BufReader::new(reader);
    writer
        .write_all(b"+OK RetroWeb POP3 Server (Prodigy/AOL/Hotmail) Ready\r\n")
        .await?;

    let mut pending_user = String::new();
    let mut authed_email: Option<String> = None;
    let mut snapshot: Vec<MailMessage> = Vec::new();
    let mut deleted_uids: HashSet<u64> = HashSet::new();
    let mut line = String::new();

    loop {
        line.clear();
        let n =
            tokio::time::timeout(Duration::from_secs(120), lines.read_line(&mut line)).await??;
        if n == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        let (cmd, arg) = split_cmd(trimmed);
        let cmd_up = cmd.to_ascii_uppercase();

        match cmd_up.as_str() {
            "CAPA" => {
                writer
                    .write_all(b"+OK Capability list follows\r\nUSER\r\nUIDL\r\nTOP\r\nSASL PLAIN\r\n.\r\n")
                    .await?;
            }
            "USER" => {
                pending_user = arg.trim().to_string();
                writer
                    .write_all(b"+OK User accepted, send PASS\r\n")
                    .await?;
            }
            "PASS" => {
                if let Some(acc) = store.authenticate(&pending_user, arg.trim(), None).await {
                    snapshot = store.list_folder_messages(&acc.email, "INBOX").await;
                    deleted_uids.clear();
                    writer
                        .write_all(
                            format!("+OK {} has {} messages\r\n", acc.email, snapshot.len())
                                .as_bytes(),
                        )
                        .await?;
                    authed_email = Some(acc.email);
                } else {
                    writer
                        .write_all(b"-ERR Invalid username or password\r\n")
                        .await?;
                }
            }
            "AUTH" => {
                let (mech, init) = split_cmd(arg);
                if mech.eq_ignore_ascii_case("PLAIN") {
                    let tok = if init.is_empty() {
                        writer.write_all(b"+ \r\n").await?;
                        let mut r = String::new();
                        lines.read_line(&mut r).await?;
                        r.trim().to_string()
                    } else {
                        init.trim().to_string()
                    };
                    if let Some((u, p)) = decode_sasl_plain(&tok) {
                        if let Some(acc) = store.authenticate(&u, &p, None).await {
                            snapshot = store.list_folder_messages(&acc.email, "INBOX").await;
                            authed_email = Some(acc.email);
                            writer.write_all(b"+OK Logged in\r\n").await?;
                            continue;
                        }
                    }
                    writer.write_all(b"-ERR Auth failed\r\n").await?;
                } else {
                    writer.write_all(b"-ERR Unsupported mechanism\r\n").await?;
                }
            }
            "STAT" if authed_email.is_some() => {
                let active: Vec<_> = snapshot
                    .iter()
                    .filter(|m| !deleted_uids.contains(&m.uid))
                    .collect();
                let bytes: usize = active.iter().map(|m| m.raw_rfc822.len()).sum();
                writer
                    .write_all(format!("+OK {} {}\r\n", active.len(), bytes).as_bytes())
                    .await?;
            }
            "LIST" if authed_email.is_some() => {
                if let Ok(idx) = arg.trim().parse::<usize>() {
                    if let Some(m) = snapshot
                        .get(idx.saturating_sub(1))
                        .filter(|m| !deleted_uids.contains(&m.uid))
                    {
                        writer
                            .write_all(format!("+OK {} {}\r\n", idx, m.raw_rfc822.len()).as_bytes())
                            .await?;
                    } else {
                        writer.write_all(b"-ERR No such message\r\n").await?;
                    }
                } else {
                    writer.write_all(b"+OK Scan listing follows\r\n").await?;
                    for (i, m) in snapshot.iter().enumerate() {
                        if !deleted_uids.contains(&m.uid) {
                            writer
                                .write_all(
                                    format!("{} {}\r\n", i + 1, m.raw_rfc822.len()).as_bytes(),
                                )
                                .await?;
                        }
                    }
                    writer.write_all(b".\r\n").await?;
                }
            }
            "UIDL" if authed_email.is_some() => {
                if let Ok(idx) = arg.trim().parse::<usize>() {
                    if let Some(m) = snapshot
                        .get(idx.saturating_sub(1))
                        .filter(|m| !deleted_uids.contains(&m.uid))
                    {
                        writer
                            .write_all(format!("+OK {} uid-{}\r\n", idx, m.uid).as_bytes())
                            .await?;
                    } else {
                        writer.write_all(b"-ERR No such message\r\n").await?;
                    }
                } else {
                    writer.write_all(b"+OK UIDL listing follows\r\n").await?;
                    for (i, m) in snapshot.iter().enumerate() {
                        if !deleted_uids.contains(&m.uid) {
                            writer
                                .write_all(format!("{} uid-{}\r\n", i + 1, m.uid).as_bytes())
                                .await?;
                        }
                    }
                    writer.write_all(b".\r\n").await?;
                }
            }
            "RETR" if authed_email.is_some() => {
                let idx: usize = arg.trim().parse().unwrap_or(0);
                if let Some(m) = snapshot
                    .get(idx.saturating_sub(1))
                    .filter(|m| !deleted_uids.contains(&m.uid))
                {
                    if let Some(ref email) = authed_email {
                        let _ = store.get_message_and_mark_seen(email, m.uid).await;
                    }
                    writer
                        .write_all(format!("+OK {} octets\r\n", m.raw_rfc822.len()).as_bytes())
                        .await?;
                    writer
                        .write_all(dot_stuff(&m.raw_rfc822).as_bytes())
                        .await?;
                    writer.write_all(b".\r\n").await?;
                } else {
                    writer.write_all(b"-ERR No such message\r\n").await?;
                }
            }
            "TOP" if authed_email.is_some() => {
                let mut parts = arg.split_whitespace();
                let idx: usize = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
                let body_lines: usize = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
                if let Some(m) = snapshot
                    .get(idx.saturating_sub(1))
                    .filter(|m| !deleted_uids.contains(&m.uid))
                {
                    let (hdr, bdy) = split_rfc822_hdr_body(&m.raw_rfc822);
                    let preview: String = bdy
                        .lines()
                        .take(body_lines)
                        .map(|l| format!("{l}\r\n"))
                        .collect();
                    let combined = format!("{hdr}\r\n\r\n{preview}");
                    writer.write_all(b"+OK Top of message follows\r\n").await?;
                    writer.write_all(dot_stuff(&combined).as_bytes()).await?;
                    writer.write_all(b".\r\n").await?;
                } else {
                    writer.write_all(b"-ERR No such message\r\n").await?;
                }
            }
            "DELE" if authed_email.is_some() => {
                let idx: usize = arg.trim().parse().unwrap_or(0);
                if let Some(m) = snapshot.get(idx.saturating_sub(1)) {
                    deleted_uids.insert(m.uid);
                    writer
                        .write_all(b"+OK Message marked for deletion\r\n")
                        .await?;
                } else {
                    writer.write_all(b"-ERR No such message\r\n").await?;
                }
            }
            "RSET" if authed_email.is_some() => {
                deleted_uids.clear();
                writer.write_all(b"+OK Reset\r\n").await?;
            }
            "NOOP" => {
                writer.write_all(b"+OK\r\n").await?;
            }
            "QUIT" => {
                if let Some(ref email) = authed_email {
                    for uid in &deleted_uids {
                        let _ = store.move_or_delete_message(email, *uid, "Trash").await;
                    }
                }
                writer.write_all(b"+OK Bye\r\n").await?;
                break;
            }
            _ => {
                writer
                    .write_all(b"-ERR Command not valid in current state\r\n")
                    .await?;
            }
        }
    }
    Ok(())
}

// ═════════════════════════════════════════════════════════════════════════════
// 3. IMAP4rev1 SERVER (RFC 3501 — Outlook Express / Netscape / Thunderbird)
// ═════════════════════════════════════════════════════════════════════════════

async fn handle_imap_session(stream: TcpStream, store: Arc<MailStore>) -> Result<()> {
    let (reader, mut writer) = stream.into_split();
    let mut lines = BufReader::new(reader);
    writer
        .write_all(
            b"* OK [CAPABILITY IMAP4rev1 LITERAL+ AUTH=PLAIN] RetroWeb IMAP4rev1 Server Ready\r\n",
        )
        .await?;

    let mut authed_email: Option<String> = None;
    let mut selected_folder: Option<String> = None;
    let mut read_only = false;
    let mut line = String::new();

    loop {
        line.clear();
        let n =
            tokio::time::timeout(Duration::from_secs(180), lines.read_line(&mut line)).await??;
        if n == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            continue;
        }

        let (tag, rest) = split_cmd(trimmed);
        let (cmd_raw, args_raw) = split_cmd(rest);
        let mut cmd_up = cmd_raw.to_ascii_uppercase();
        let mut is_uid_cmd = false;
        let mut args = args_raw;

        if cmd_up == "UID" {
            is_uid_cmd = true;
            let (sub, sub_args) = split_cmd(args_raw);
            cmd_up = sub.to_ascii_uppercase();
            args = sub_args;
        }

        match cmd_up.as_str() {
            "CAPABILITY" => {
                writer
                    .write_all(
                        format!(
                            "* CAPABILITY IMAP4rev1 LITERAL+ AUTH=PLAIN CHILDREN\r\n{tag} OK CAPABILITY completed\r\n"
                        )
                        .as_bytes(),
                    )
                    .await?;
            }
            "NOOP" | "CHECK" => {
                writer
                    .write_all(format!("{tag} OK {cmd_up} completed\r\n").as_bytes())
                    .await?;
            }
            "LOGIN" => {
                let toks = parse_imap_tokens(args);
                if toks.len() >= 2 {
                    if let Some(acc) = store.authenticate(&toks[0], &toks[1], None).await {
                        authed_email = Some(acc.email);
                        writer
                            .write_all(format!("{tag} OK LOGIN completed\r\n").as_bytes())
                            .await?;
                    } else {
                        writer
                            .write_all(format!("{tag} NO LOGIN failed\r\n").as_bytes())
                            .await?;
                    }
                } else {
                    writer
                        .write_all(format!("{tag} BAD LOGIN arguments\r\n").as_bytes())
                        .await?;
                }
            }
            "AUTHENTICATE" => {
                let (mech, init) = split_cmd(args);
                if mech.eq_ignore_ascii_case("PLAIN") {
                    let b64_tok = if init.is_empty() {
                        writer.write_all(b"+ \r\n").await?;
                        let mut r = String::new();
                        lines.read_line(&mut r).await?;
                        r.trim().to_string()
                    } else {
                        init.trim().to_string()
                    };
                    if let Some((u, p)) = decode_sasl_plain(&b64_tok) {
                        if let Some(acc) = store.authenticate(&u, &p, None).await {
                            authed_email = Some(acc.email);
                            writer
                                .write_all(
                                    format!("{tag} OK AUTHENTICATE completed\r\n").as_bytes(),
                                )
                                .await?;
                            continue;
                        }
                    }
                    writer
                        .write_all(format!("{tag} NO AUTHENTICATE failed\r\n").as_bytes())
                        .await?;
                } else {
                    writer
                        .write_all(format!("{tag} NO Unsupported auth\r\n").as_bytes())
                        .await?;
                }
            }
            "LIST" | "LSUB" if authed_email.is_some() => {
                let toks = parse_imap_tokens(args);
                let pat = toks.get(1).map(|s| s.as_str()).unwrap_or("*");
                if pat.is_empty() {
                    writer
                        .write_all(
                            format!("* {cmd_up} (\\Noselect) \"/\" \"\"\r\n{tag} OK {cmd_up} completed\r\n")
                                .as_bytes(),
                        )
                        .await?;
                } else {
                    for mb in ["INBOX", "Sent", "Drafts", "Trash"] {
                        writer
                            .write_all(
                                format!("* {cmd_up} (\\HasNoChildren) \"/\" \"{mb}\"\r\n")
                                    .as_bytes(),
                            )
                            .await?;
                    }
                    writer
                        .write_all(format!("{tag} OK {cmd_up} completed\r\n").as_bytes())
                        .await?;
                }
            }
            "STATUS" if authed_email.is_some() => {
                let email = authed_email.as_ref().unwrap();
                let toks = parse_imap_tokens(args);
                let folder =
                    normalize_imap_folder(toks.first().map(|s| s.as_str()).unwrap_or("INBOX"));
                let msgs = store.list_folder_messages(email, &folder).await;
                let unseen = msgs.iter().filter(|m| !m.seen).count();
                let uidnext = msgs.last().map(|m| m.uid + 1).unwrap_or(1);
                writer
                    .write_all(
                        format!(
                            "* STATUS \"{folder}\" (MESSAGES {} RECENT 0 UIDNEXT {uidnext} UIDVALIDITY 1 UNSEEN {unseen})\r\n{tag} OK STATUS completed\r\n",
                            msgs.len()
                        )
                        .as_bytes(),
                    )
                    .await?;
            }
            "SELECT" | "EXAMINE" if authed_email.is_some() => {
                let email = authed_email.as_ref().unwrap();
                let toks = parse_imap_tokens(args);
                let folder =
                    normalize_imap_folder(toks.first().map(|s| s.as_str()).unwrap_or("INBOX"));
                read_only = cmd_up == "EXAMINE";
                selected_folder = Some(folder.clone());
                let msgs = store.list_folder_messages(email, &folder).await;
                let unseen_seq = msgs
                    .iter()
                    .position(|m| !m.seen)
                    .map(|i| i + 1)
                    .unwrap_or(0);
                let uidnext = msgs.last().map(|m| m.uid + 1).unwrap_or(1);
                let mut resp = format!(
                    "* {} EXISTS\r\n\
* 0 RECENT\r\n\
* FLAGS (\\Seen \\Answered \\Flagged \\Deleted \\Draft)\r\n\
* OK [PERMANENTFLAGS (\\Seen \\Deleted \\*)] Limited\r\n\
* OK [UIDVALIDITY 1] UIDs valid\r\n\
* OK [UIDNEXT {uidnext}] Predicted next UID\r\n",
                    msgs.len()
                );
                if unseen_seq > 0 {
                    resp.push_str(&format!("* OK [UNSEEN {unseen_seq}] First unseen\r\n"));
                }
                let mode_tag = if read_only { "READ-ONLY" } else { "READ-WRITE" };
                resp.push_str(&format!("{tag} OK [{mode_tag}] {cmd_up} completed\r\n"));
                writer.write_all(resp.as_bytes()).await?;
            }
            "CREATE" | "SUBSCRIBE" | "UNSUBSCRIBE" if authed_email.is_some() => {
                writer
                    .write_all(format!("{tag} OK {cmd_up} completed\r\n").as_bytes())
                    .await?;
            }
            "SEARCH" if authed_email.is_some() => {
                let email = authed_email.as_ref().unwrap();
                let folder = selected_folder
                    .clone()
                    .unwrap_or_else(|| "INBOX".to_string());
                let msgs = store.list_folder_messages(email, &folder).await;
                let upper_q = args.to_ascii_uppercase();
                let mut ids = Vec::new();
                for (i, m) in msgs.iter().enumerate() {
                    if upper_q.contains("UNSEEN") && m.seen {
                        continue;
                    }
                    if upper_q.contains("DELETED") && !upper_q.contains("UNDELETED") && !m.deleted {
                        continue;
                    }
                    ids.push(if is_uid_cmd {
                        m.uid.to_string()
                    } else {
                        (i + 1).to_string()
                    });
                }
                let joined = ids.join(" ");
                if joined.is_empty() {
                    writer.write_all(b"* SEARCH\r\n").await?;
                } else {
                    writer
                        .write_all(format!("* SEARCH {joined}\r\n").as_bytes())
                        .await?;
                }
                writer
                    .write_all(format!("{tag} OK SEARCH completed\r\n").as_bytes())
                    .await?;
            }
            "FETCH" if authed_email.is_some() => {
                let email = authed_email.as_ref().unwrap();
                let folder = selected_folder
                    .clone()
                    .unwrap_or_else(|| "INBOX".to_string());
                let (seq_set, items_spec) = split_cmd(args);
                let _guard = store.mailbox_append_lock.lock().await;
                let mut box_data = store.load_mailbox(email).await;
                let folder_indices: Vec<usize> = box_data
                    .messages
                    .iter()
                    .enumerate()
                    .filter(|(_, m)| m.folder.eq_ignore_ascii_case(&folder) && !m.deleted)
                    .map(|(idx, _)| idx)
                    .collect();

                let max_val = if is_uid_cmd {
                    folder_indices
                        .last()
                        .map(|&idx| box_data.messages[idx].uid)
                        .unwrap_or(0)
                } else {
                    folder_indices.len() as u64
                };

                let spec_up = items_spec.to_ascii_uppercase();
                let mut mark_seen = !read_only
                    && !spec_up.contains(".PEEK")
                    && (spec_up.contains("RFC822")
                        || spec_up.contains("BODY[")
                        || spec_up == "BODY")
                    && !spec_up.contains("RFC822.SIZE")
                    && !spec_up.contains("RFC822.HEADER");
                if spec_up.contains("RFC822.HEADER")
                    && !spec_up.contains("RFC822.TEXT")
                    && !spec_up.contains("BODY[]")
                {
                    mark_seen = false;
                }

                let mut changed = false;
                for (seq_zero, &msg_vec_idx) in folder_indices.iter().enumerate() {
                    let seq_num = (seq_zero + 1) as u64;
                    let uid = box_data.messages[msg_vec_idx].uid;
                    let target_num = if is_uid_cmd { uid } else { seq_num };
                    if !imap_seq_matches(seq_set, target_num, max_val) {
                        continue;
                    }
                    if mark_seen && !box_data.messages[msg_vec_idx].seen {
                        box_data.messages[msg_vec_idx].seen = true;
                        changed = true;
                    }
                    let msg = &box_data.messages[msg_vec_idx];
                    let fetch_line =
                        format_imap_fetch_response(seq_num, msg, items_spec, is_uid_cmd);
                    writer.write_all(fetch_line.as_bytes()).await?;
                }
                if changed {
                    let _ = store.save_mailbox(email, &box_data).await;
                }
                writer
                    .write_all(format!("{tag} OK FETCH completed\r\n").as_bytes())
                    .await?;
            }
            "STORE" if authed_email.is_some() => {
                let email = authed_email.as_ref().unwrap();
                let folder = selected_folder
                    .clone()
                    .unwrap_or_else(|| "INBOX".to_string());
                let (seq_set, rest_store) = split_cmd(args);
                let up_store = rest_store.to_ascii_uppercase();
                let _guard = store.mailbox_append_lock.lock().await;
                let mut box_data = store.load_mailbox(email).await;
                let folder_indices: Vec<usize> = box_data
                    .messages
                    .iter()
                    .enumerate()
                    .filter(|(_, m)| m.folder.eq_ignore_ascii_case(&folder) && !m.deleted)
                    .map(|(idx, _)| idx)
                    .collect();
                let max_val = if is_uid_cmd {
                    folder_indices
                        .last()
                        .map(|&idx| box_data.messages[idx].uid)
                        .unwrap_or(0)
                } else {
                    folder_indices.len() as u64
                };

                for (seq_zero, &msg_idx) in folder_indices.iter().enumerate() {
                    let seq_num = (seq_zero + 1) as u64;
                    let uid = box_data.messages[msg_idx].uid;
                    let n_val = if is_uid_cmd { uid } else { seq_num };
                    if !imap_seq_matches(seq_set, n_val, max_val) {
                        continue;
                    }
                    let m = &mut box_data.messages[msg_idx];
                    if up_store.starts_with("-FLAGS") {
                        if up_store.contains("\\SEEN") {
                            m.seen = false;
                        }
                        if up_store.contains("\\DELETED") {
                            m.deleted = false;
                        }
                    } else if up_store.starts_with("+FLAGS") {
                        if up_store.contains("\\SEEN") {
                            m.seen = true;
                        }
                        if up_store.contains("\\DELETED") {
                            m.deleted = true;
                        }
                    } else {
                        m.seen = up_store.contains("\\SEEN");
                        m.deleted = up_store.contains("\\DELETED");
                    }
                    if !up_store.contains(".SILENT") {
                        let fl = imap_flags_str(m);
                        writer
                            .write_all(format!("* {seq_num} FETCH (FLAGS ({fl}))\r\n").as_bytes())
                            .await?;
                    }
                }
                let _ = store.save_mailbox(email, &box_data).await;
                writer
                    .write_all(format!("{tag} OK STORE completed\r\n").as_bytes())
                    .await?;
            }
            "EXPUNGE" | "CLOSE" if authed_email.is_some() => {
                let email = authed_email.as_ref().unwrap();
                let _guard = store.mailbox_append_lock.lock().await;
                let mut box_data = store.load_mailbox(email).await;
                box_data.messages.retain(|m| !m.deleted);
                let _ = store.save_mailbox(email, &box_data).await;
                if cmd_up == "CLOSE" {
                    selected_folder = None;
                }
                writer
                    .write_all(format!("{tag} OK {cmd_up} completed\r\n").as_bytes())
                    .await?;
            }
            "APPEND" if authed_email.is_some() => {
                // `<tag> APPEND "Sent" (\Seen) {342}`
                let email = authed_email.as_ref().unwrap().clone();
                let toks = parse_imap_tokens(args);
                let folder =
                    normalize_imap_folder(toks.first().map(|s| s.as_str()).unwrap_or("Sent"));
                if let Some(lit_len) = extract_imap_literal_len(args) {
                    if !args.trim_end().ends_with("+} ") && !args.contains("+}") {
                        writer.write_all(b"+ Ready for literal data\r\n").await?;
                    }
                    let mut buf = vec![0u8; lit_len];
                    lines.read_exact(&mut buf).await?;
                    let mut trail = String::new();
                    let _ = lines.read_line(&mut trail).await;
                    let raw = String::from_utf8_lossy(&buf).into_owned();
                    let parsed = parse_rfc822_message(&raw);
                    let (d_rfc, d_short, d_int) = current_mail_dates();
                    let _ = store
                        .append_to_mailbox(
                            &email,
                            &folder,
                            if parsed.from.is_empty() {
                                &email
                            } else {
                                &parsed.from
                            },
                            &parsed.to,
                            &parsed.subject,
                            &d_rfc,
                            &d_short,
                            &d_int,
                            &parsed.body_text,
                            &raw,
                            true,
                        )
                        .await;
                    writer
                        .write_all(format!("{tag} OK APPEND completed\r\n").as_bytes())
                        .await?;
                } else {
                    writer
                        .write_all(format!("{tag} BAD APPEND missing literal\r\n").as_bytes())
                        .await?;
                }
            }
            "LOGOUT" => {
                writer
                    .write_all(
                        format!("* BYE RetroWeb IMAP4rev1 Server logging out\r\n{tag} OK LOGOUT completed\r\n")
                            .as_bytes(),
                    )
                    .await?;
                break;
            }
            _ => {
                writer
                    .write_all(format!("{tag} BAD Unsupported command {cmd_up}\r\n").as_bytes())
                    .await?;
            }
        }
    }
    Ok(())
}

fn format_imap_fetch_response(
    seq_num: u64,
    msg: &MailMessage,
    spec: &str,
    force_uid: bool,
) -> String {
    let up = spec.to_ascii_uppercase();
    let mut parts = Vec::new();

    if force_uid || up.contains("UID") || up == "ALL" || up == "FAST" || up == "FULL" {
        parts.push(format!("UID {}", msg.uid));
    }
    if up.contains("FLAGS") || up == "ALL" || up == "FAST" || up == "FULL" {
        parts.push(format!("FLAGS ({})", imap_flags_str(msg)));
    }
    if up.contains("INTERNALDATE") || up == "ALL" || up == "FAST" || up == "FULL" {
        parts.push(format!("INTERNALDATE \"{}\"", msg.internal_date));
    }
    if up.contains("RFC822.SIZE") || up == "ALL" || up == "FAST" || up == "FULL" {
        parts.push(format!("RFC822.SIZE {}", msg.raw_rfc822.len()));
    }
    if up.contains("ENVELOPE") || up == "ALL" || up == "FULL" {
        parts.push(format!(
            "ENVELOPE ({} {} (({} NIL {} {})) (({} NIL {} {})) (({} NIL {} {})) ((NIL NIL {} {})) NIL NIL NIL NIL)",
            imap_q(&msg.date_rfc2822),
            imap_q(&msg.subject),
            imap_q(&msg.from),
            imap_q(extract_bare_email(&msg.from).split('@').next().unwrap_or("user")),
            imap_q(extract_bare_email(&msg.from).split('@').nth(1).unwrap_or("retroweb.org")),
            imap_q(&msg.from),
            imap_q(extract_bare_email(&msg.from).split('@').next().unwrap_or("user")),
            imap_q(extract_bare_email(&msg.from).split('@').nth(1).unwrap_or("retroweb.org")),
            imap_q(&msg.from),
            imap_q(extract_bare_email(&msg.from).split('@').next().unwrap_or("user")),
            imap_q(extract_bare_email(&msg.from).split('@').nth(1).unwrap_or("retroweb.org")),
            imap_q(extract_bare_email(&msg.to).split('@').next().unwrap_or("user")),
            imap_q(extract_bare_email(&msg.to).split('@').nth(1).unwrap_or("retroweb.org")),
        ));
    }

    let (hdr, bdy) = split_rfc822_hdr_body(&msg.raw_rfc822);
    let hdr_crlf = format!("{hdr}\r\n\r\n");

    if up.contains("BODY[]") || up.contains("BODY.PEEK[]") {
        parts.push(format!(
            "BODY[] {{{}}}\r\n{}",
            msg.raw_rfc822.len(),
            msg.raw_rfc822
        ));
    } else if up.contains("RFC822.HEADER") {
        parts.push(format!(
            "RFC822.HEADER {{{}}}\r\n{}",
            hdr_crlf.len(),
            hdr_crlf
        ));
    } else if up.contains("BODY[HEADER") || up.contains("BODY.PEEK[HEADER") {
        parts.push(format!(
            "BODY[HEADER] {{{}}}\r\n{}",
            hdr_crlf.len(),
            hdr_crlf
        ));
    } else if up.contains("RFC822.TEXT")
        || up.contains("BODY[TEXT]")
        || up.contains("BODY.PEEK[TEXT]")
    {
        let tag_lbl = if up.contains("RFC822.TEXT") {
            "RFC822.TEXT"
        } else {
            "BODY[TEXT]"
        };
        parts.push(format!("{tag_lbl} {{{}}}\r\n{}", bdy.len(), bdy));
    } else if up.contains("RFC822") && !up.contains("RFC822.SIZE") {
        parts.push(format!(
            "RFC822 {{{}}}\r\n{}",
            msg.raw_rfc822.len(),
            msg.raw_rfc822
        ));
    }

    format!("* {seq_num} FETCH ({})\r\n", parts.join(" "))
}

fn imap_flags_str(m: &MailMessage) -> String {
    let mut f = Vec::new();
    if m.seen {
        f.push("\\Seen");
    }
    if m.deleted {
        f.push("\\Deleted");
    }
    f.join(" ")
}

fn imap_q(s: &str) -> String {
    let clean = s.replace('\\', "\\\\").replace('"', "\\\"");
    format!("\"{clean}\"")
}

fn imap_seq_matches(set_str: &str, val: u64, max_val: u64) -> bool {
    for part in set_str.trim().split(',') {
        if let Some((a, b)) = part.split_once(':') {
            let start = if a == "*" {
                max_val
            } else {
                a.parse().unwrap_or(1)
            };
            let end = if b == "*" {
                max_val
            } else {
                b.parse().unwrap_or(max_val)
            };
            let (lo, hi) = if start <= end {
                (start, end)
            } else {
                (end, start)
            };
            if val >= lo && val <= hi {
                return true;
            }
        } else {
            let single = if part == "*" {
                max_val
            } else {
                part.parse().unwrap_or(0)
            };
            if val == single {
                return true;
            }
        }
    }
    false
}

fn parse_imap_tokens(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut chars = s.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
        } else if c == '"' {
            chars.next();
            let mut val = String::new();
            while let Some(ch) = chars.next() {
                if ch == '\\' {
                    if let Some(esc) = chars.next() {
                        val.push(esc);
                    }
                } else if ch == '"' {
                    break;
                } else {
                    val.push(ch);
                }
            }
            out.push(val);
        } else {
            let mut val = String::new();
            while let Some(&ch) = chars.peek() {
                if ch.is_whitespace() {
                    break;
                }
                val.push(ch);
                chars.next();
            }
            out.push(val);
        }
    }
    out
}

fn normalize_imap_folder(f: &str) -> String {
    match f.trim().trim_matches('"').to_ascii_lowercase().as_str() {
        "inbox" => "INBOX".to_string(),
        "sent" | "sent items" | "sent messages" => "Sent".to_string(),
        "drafts" => "Drafts".to_string(),
        "trash" | "deleted" | "deleted items" => "Trash".to_string(),
        other => other.to_string(),
    }
}

fn extract_imap_literal_len(args: &str) -> Option<usize> {
    let lb = args.rfind('{')?;
    let rb = args[lb + 1..].find('}')?;
    let inner = args[lb + 1..lb + 1 + rb].trim_end_matches('+');
    inner.parse().ok()
}

// ── RFC 822 & SASL Helpers ───────────────────────────────────────────────────

struct ParsedRfc822 {
    from: String,
    to: String,
    subject: String,
    body_text: String,
}

fn parse_rfc822_message(raw: &str) -> ParsedRfc822 {
    let (hdr_block, body_block) = split_rfc822_hdr_body(raw);
    let mut from = String::new();
    let mut to = String::new();
    let mut subject = String::new();
    let mut content_type = String::new();
    let mut transfer_encoding = String::new();

    // Unfold continuation header lines
    let mut headers: Vec<String> = Vec::new();
    for line in hdr_block.lines() {
        if (line.starts_with(' ') || line.starts_with('\t')) && !headers.is_empty() {
            if let Some(last) = headers.last_mut() {
                last.push(' ');
                last.push_str(line.trim());
            }
        } else {
            headers.push(line.to_string());
        }
    }

    for h in headers {
        if let Some((k, v)) = h.split_once(':') {
            match k.trim().to_ascii_lowercase().as_str() {
                "from" => from = v.trim().to_string(),
                "to" => to = v.trim().to_string(),
                "subject" => subject = v.trim().to_string(),
                "content-type" => content_type = v.trim().to_string(),
                "content-transfer-encoding" => transfer_encoding = v.trim().to_string(),
                _ => {}
            }
        }
    }

    let body_text = extract_plain_body(&content_type, &transfer_encoding, body_block, 0);
    ParsedRfc822 {
        from,
        to,
        subject,
        body_text,
    }
}

fn extract_plain_body(content_type: &str, transfer_encoding: &str, body: &str, depth: usize) -> String {
    let ct_low = content_type.to_ascii_lowercase();
    if depth < 4 && ct_low.contains("multipart/") {
        if let Some(b_pos) = ct_low.find("boundary=") {
            let boundary = content_type[b_pos + 9..].trim().split(';').next().unwrap_or("").trim().trim_matches('"');
            if !boundary.is_empty() {
                let delim = format!("--{boundary}");
                for part in body.split(&delim).skip(1) {
                    if part.starts_with("--") { break; }
                    let (headers, part_body) = split_rfc822_hdr_body(part.trim_start_matches(['\r', '\n']));
                    let mut part_type = "";
                    let mut part_encoding = "";
                    for line in headers.lines() {
                        if let Some((key, value)) = line.split_once(':') {
                            if key.trim().eq_ignore_ascii_case("content-type") { part_type = value.trim(); }
                            if key.trim().eq_ignore_ascii_case("content-transfer-encoding") { part_encoding = value.trim(); }
                        }
                    }
                    if part_type.is_empty() || part_type.to_ascii_lowercase().starts_with("text/plain") || part_type.to_ascii_lowercase().starts_with("multipart/") {
                        return extract_plain_body(part_type, part_encoding, part_body, depth + 1);
                    }
                }
            }
        }
    }
    let bytes = if transfer_encoding.eq_ignore_ascii_case("base64") {
        let compact: String = body.chars().filter(|c| !c.is_ascii_whitespace()).collect();
        base64::engine::general_purpose::STANDARD.decode(compact).unwrap_or_else(|_| body.as_bytes().to_vec())
    } else if transfer_encoding.eq_ignore_ascii_case("quoted-printable") {
        let input = body.as_bytes();
        let mut out = Vec::with_capacity(input.len());
        let mut i = 0;
        while i < input.len() {
            if input[i] == b'=' {
                if input.get(i+1..i+3) == Some(b"\r\n") { i += 3; continue; }
                if input.get(i+1) == Some(&b'\n') { i += 2; continue; }
                if i + 2 < input.len() {
                    if let (Some(a), Some(b)) = ((input[i+1] as char).to_digit(16), (input[i+2] as char).to_digit(16)) {
                        out.push((a * 16 + b) as u8); i += 3; continue;
                    }
                }
            }
            out.push(input[i]); i += 1;
        }
        out
    } else { body.as_bytes().to_vec() };
    // Common legacy mail encodings; ASCII is a subset of UTF-8.
    let text = if ct_low.contains("charset=iso-8859-1") || ct_low.contains("charset=\"iso-8859-1\"") {
        bytes.iter().map(|&b| char::from(b)).collect::<String>()
    } else if ct_low.contains("windows-1252") {
        const EXT: [char; 32] = ['€', '\u{81}', '‚', 'ƒ', '„', '…', '†', '‡', 'ˆ', '‰', 'Š', '‹', 'Œ', '\u{8d}', 'Ž', '\u{8f}', '\u{90}', '‘', '’', '“', '”', '•', '–', '—', '˜', '™', 'š', '›', 'œ', '\u{9d}', 'ž', 'Ÿ'];
        bytes.iter().map(|&b| if (0x80..=0x9f).contains(&b) { EXT[(b - 0x80) as usize] } else { char::from(b) }).collect()
    } else {
        String::from_utf8_lossy(&bytes).into_owned()
    };
    text.trim_end().to_string()
}

fn split_rfc822_hdr_body(raw: &str) -> (&str, &str) {
    if let Some((h, b)) = raw.split_once("\r\n\r\n") {
        (h, b)
    } else if let Some((h, b)) = raw.split_once("\n\n") {
        (h, b)
    } else {
        (raw, "")
    }
}

fn dot_stuff(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 16);
    for line in raw.split('\n') {
        let l = line.trim_end_matches('\r');
        if l.starts_with('.') {
            out.push('.');
        }
        out.push_str(l);
        out.push_str("\r\n");
    }
    out
}

fn normalize_crlf(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\n', "\r\n")
}

fn split_cmd(line: &str) -> (&str, &str) {
    match line.trim().split_once(char::is_whitespace) {
        Some((a, b)) => (a.trim(), b.trim()),
        None => (line.trim(), ""),
    }
}

fn extract_angle_addr(arg: &str) -> String {
    if let Some(lt) = arg.find('<') {
        if let Some(gt) = arg[lt + 1..].find('>') {
            return arg[lt + 1..lt + 1 + gt].trim().to_ascii_lowercase();
        }
    }
    arg.split(':')
        .next_back()
        .unwrap_or(arg)
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase()
}

pub fn extract_bare_email(s: &str) -> String {
    let a = extract_angle_addr(s);
    if a.contains('@') {
        a
    } else {
        s.trim().to_ascii_lowercase()
    }
}

pub(crate) fn normalize_recipient_alias(email: &str) -> String {
    let low = email.trim().to_ascii_lowercase();
    if let Some((u, "prodigy.com")) = low.split_once('@') {
        return format!("{u}@prodigy.net");
    }
    if let Some((u, "mindspring.net")) = low.split_once('@') {
        return format!("{u}@mindspring.com");
    }
    low
}

fn decode_sasl_plain(b64_str: &str) -> Option<(String, String)> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(b64_str.trim())
        .ok()?;
    let parts: Vec<&[u8]> = bytes.split(|&b| b == 0).collect();
    if parts.len() >= 3 {
        let user = String::from_utf8_lossy(parts[1]).into_owned();
        let pass = String::from_utf8_lossy(parts[2]).into_owned();
        Some((user, pass))
    } else if parts.len() == 2 {
        let user = String::from_utf8_lossy(parts[0]).into_owned();
        let pass = String::from_utf8_lossy(parts[1]).into_owned();
        Some((user, pass))
    } else {
        None
    }
}

fn decode_b64_utf8(b64_str: &str) -> String {
    base64::engine::general_purpose::STANDARD
        .decode(b64_str.trim())
        .ok()
        .map(|b| String::from_utf8_lossy(&b).into_owned())
        .unwrap_or_default()
}

fn hash_password(salt: &str, password: &str) -> String {
    let mut h = Sha256::new();
    h.update(salt.as_bytes());
    h.update(b":retroweb-mail:");
    h.update(password.as_bytes());
    hex::encode(h.finalize())
}

fn make_hex_token(seed: &str, nanos: u128) -> String {
    let mut h = Sha256::new();
    h.update(seed.as_bytes());
    h.update(nanos.to_le_bytes());
    hex::encode(&h.finalize()[..10])
}

fn now_unix_nanos() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(1998)
}

fn current_mail_dates() -> (String, String, String) {
    // Store actual delivery time, in UTC. Old messages keep their stored dates.
    let days = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    let months = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut t: libc::tm = std::mem::zeroed();
        #[cfg(not(windows))]
        let ok = !libc::gmtime_r(&now, &mut t).is_null();
        #[cfg(windows)]
        let ok = libc::gmtime_s(&mut t, &now) == 0;
        if ok && (0..7).contains(&t.tm_wday) && (0..12).contains(&t.tm_mon) && (1..=31).contains(&t.tm_mday) {
            let (day, month, year) = (t.tm_mday, months[t.tm_mon as usize], t.tm_year + 1900);
            let (h, m, s) = (t.tm_hour, t.tm_min, t.tm_sec);
            return (
                format!("{}, {day:02} {month} {year:04} {h:02}:{m:02}:{s:02} +0000", days[t.tm_wday as usize]),
                format!("{month} {day:02}, {year:04}"),
                format!("{day:02}-{month}-{year:04} {h:02}:{m:02}:{s:02} +0000"),
            );
        }
    }
    ("Thu, 01 Jan 1970 00:00:00 +0000".into(), "Jan 01, 1970".into(), "01-Jan-1970 00:00:00 +0000".into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn aim_alias_login_and_delivery_go_to_aol_account() {
        let tmp=std::env::temp_dir().join(format!("retroweb_aim_mail_{}",now_unix_nanos()));
        let store=MailStore::new(&tmp).unwrap();
        store.register_account("alice",MailProvider::Hotmail,"secret","Alice").await.unwrap();
        store.register_account("bob",MailProvider::Aol,"secret","Bob").await.unwrap();
        assert_eq!(store.authenticate("bob@aim.com","secret",Some(MailProvider::Aol)).await.unwrap().email,"bob@aol.com");
        assert!(store.authenticate("bob@aim.com","wrong",Some(MailProvider::Aol)).await.is_none());
        assert_eq!(store.deliver_message("alice@hotmail.com",&["bob@aim.com".into()],"Alias test","body",None,false).await.unwrap(),1);
        assert!(store.list_folder_messages("bob@aol.com","INBOX").await.iter().any(|m|m.subject=="Alias test"));
        let _=std::fs::remove_dir_all(tmp);
    }

    #[test]
    fn parses_legacy_mail_transfer_encodings() {
        let qp = parse_rfc822_message("From: alice@hotmail.com\r\nContent-Type: text/plain; charset=windows-1252\r\nContent-Transfer-Encoding: quoted-printable\r\n\r\nHello=20caf=E9=21\r\n");
        assert_eq!(qp.body_text, "Hello café!");
        let multi = parse_rfc822_message("Content-Type: multipart/alternative; boundary=abc\r\n\r\n--abc\r\nContent-Type: text/plain; charset=utf-8\r\nContent-Transfer-Encoding: base64\r\n\r\nSGVsbG8gYm90IQ==\r\n--abc--\r\n");
        assert_eq!(multi.body_text, "Hello bot!");
    }

    #[tokio::test]
    async fn test_mail_signup_auth_and_cross_provider_delivery() {
        let tmp = std::env::temp_dir().join(format!("retroweb_mail_test_{}", now_unix_nanos()));
        let store = MailStore::new(&tmp).unwrap();

        let alice = store
            .register_account("alice98", MailProvider::Aol, "secret123", "Alice Netizen")
            .await
            .unwrap();
        assert_eq!(alice.email, "alice98@aol.com");

        let bob = store
            .register_account("bob_hm", MailProvider::Hotmail, "pass456", "Bob Hotmail")
            .await
            .unwrap();
        assert_eq!(bob.email, "bob_hm@hotmail.com");

        assert!(store
            .authenticate("alice98@aol.com", "secret123", None)
            .await
            .is_some());
        assert!(store
            .authenticate("alice98@aol.com", "wrong", None)
            .await
            .is_none());

        let delivered = store
            .deliver_message(
                "Alice <alice98@aol.com>",
                &["bob_hm@hotmail.com".to_string(), "echo@aol.com".to_string()],
                "Dial-up LAN party tonight!",
                "Bring your Voodoo2 rig at 8pm!",
                None,
                true,
            )
            .await
            .unwrap();
        assert_eq!(delivered, 2);

        let bob_inbox = store
            .list_folder_messages("bob_hm@hotmail.com", "INBOX")
            .await;
        assert_eq!(bob_inbox.len(), 2); // Welcome mail + Alice's mail
        assert!(bob_inbox.iter().any(|m| m.subject.contains("LAN party")));

        let alice_inbox = store.list_folder_messages("alice98@aol.com", "INBOX").await;
        assert!(alice_inbox
            .iter()
            .any(|m| m.subject.contains("Re: Dial-up LAN party")));

        let _ = std::fs::remove_dir_all(&tmp);
    }
}
