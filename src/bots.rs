//! Configured chat-completions bots shared by Messenger and local mail.
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use tokio::sync::{Mutex, RwLock, Semaphore};

pub const DEFAULT_LLM_URL: &str = "http://localhost:5001";
/// A neutral in-character fallback; technical failures remain in server logs.
pub const UNAVAILABLE_REPLY: &str = "Sorry I am busy right now, talk later.";
const MAX_BOTS: usize = 100;
const MAX_CONVERSATIONS: usize = 256;
const MAX_TURNS: usize = 12;
const MAX_INPUT_CHARS: usize = 8_000;
const MAX_RESPONSE_CHARS: usize = 8_000;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BotSampling {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_p: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub presence_penalty: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frequency_penalty: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rep_pen: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_a: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_p: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub typical: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tfs: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dynatemp_range: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dynatemp_exponent: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub smoothing_factor: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mirostat_tau: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mirostat_eta: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dry_multiplier: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dry_base: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub xtc_threshold: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub xtc_probability: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub nsigma: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_completion_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_context_length: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub top_k: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rep_pen_range: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mirostat: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dry_allowed_length: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dry_penalty_last_n: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seed: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub banned_tokens: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stop: Option<Vec<String>>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct BotConfig {
    pub email: String,
    #[serde(default = "default_url")]
    pub url: String,
    #[serde(default)]
    pub model: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub api_key: String,
    #[serde(default, skip_serializing)]
    pub clear_api_key: bool,
    #[serde(default)]
    pub sampling: BotSampling,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub character: Option<serde_json::Value>,
    /// A re-encoded 96x96 PNG, base64 encoded in the bot configuration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub avatar_png: Option<String>,
}
impl std::fmt::Debug for BotConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BotConfig").field("email", &self.email).field("has_api_key", &!self.api_key.is_empty()).finish_non_exhaustive()
    }
}
fn default_url() -> String {
    DEFAULT_LLM_URL.to_string()
}

#[derive(Clone, Serialize)]
struct ChatMessage {
    role: &'static str,
    content: String,
}

type Conversation = Arc<Mutex<VecDeque<ChatMessage>>>;

pub struct BotService {
    path: PathBuf,
    bots: RwLock<Vec<BotConfig>>,
    conversations: Mutex<HashMap<(String, String, String), Conversation>>,
    slots: Semaphore,
    client: reqwest::Client,
}

pub fn completion_url(raw: &str) -> Result<String> {
    let mut url = url::Url::parse(raw.trim()).context("enter a valid Chat Completions LLM URL")?;
    if !matches!(url.scheme(), "http" | "https")
        || url.host_str().is_none()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.query().is_some()
        || url.fragment().is_some()
    {
        bail!("URL must be HTTP or HTTPS, without credentials, query, or fragment");
    }
    let path = url.path().trim_end_matches('/');
    let path = if path.ends_with("/chat/completions") {
        path.to_string()
    } else if path.ends_with("/v1") {
        format!("{path}/chat/completions")
    } else {
        format!("{path}/v1/chat/completions")
    };
    url.set_path(&path);
    Ok(url.to_string())
}

fn valid_email(email: &str) -> bool {
    let Some((user, domain)) = email.split_once('@') else {
        return false;
    };
    !user.is_empty()
        && user.len() <= 64
        && !domain.is_empty()
        && domain.len() <= 253
        && user
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"._+-".contains(&c))
        && domain.split('.').all(|part| {
            !part.is_empty()
                && !part.starts_with('-')
                && !part.ends_with('-')
                && part.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
}

impl BotService {
    pub fn new(data_dir: &Path) -> Result<Arc<Self>> {
        let path = data_dir.join("bots.json");
        let bots = if path.exists() {
            let data = std::fs::read(&path).context("reading bot configuration")?;
            serde_json::from_slice::<Vec<BotConfig>>(&data).context("parsing bot configuration")?
        } else {
            Vec::new()
        };
        let client = crate::ape_net::http_client_builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(90))
            .connect_timeout(Duration::from_secs(5))
            .build()?;
        Ok(Arc::new(Self {
            path,
            bots: RwLock::new(bots),
            conversations: Mutex::new(HashMap::new()),
            slots: Semaphore::new(4),
            client,
        }))
    }

    pub async fn list(&self) -> Vec<BotConfig> {
        self.bots.read().await.clone()
    }
    pub async fn get(&self, email: &str) -> Option<BotConfig> {
        let email = crate::mail_server::normalize_recipient_alias(email);
        self.bots
            .read()
            .await
            .iter()
            .find(|b| b.email == email)
            .cloned()
    }
    pub async fn upsert(&self, mut bot: BotConfig) -> Result<()> {
        bot.email = crate::mail_server::normalize_recipient_alias(&bot.email);
        bot.url = bot.url.trim().trim_end_matches('/').to_string();
        bot.model = bot.model.trim().to_string();
        if !valid_email(&bot.email) {
            bail!("enter a valid bot email address");
        }
        if bot.email.starts_with("echo@") || bot.email.starts_with("postmaster@") {
            bail!("echo and postmaster addresses are reserved");
        }
        if bot.model.len() > 200 {
            bail!("model name is too long");
        }
        completion_url(&bot.url)?;
        bot.api_key = bot.api_key.trim().to_owned();
        if bot.api_key.len() > 8192 || !bot.api_key.bytes().all(|b| (33..=126).contains(&b)) { bail!("Invalid API key"); }
        if bot.clear_api_key { bot.api_key.clear(); }
        for phrases in [&mut bot.sampling.banned_tokens, &mut bot.sampling.stop] {
            if let Some(items) = phrases { items.retain(|v| !v.trim().is_empty()); if items.is_empty() { *phrases = None; } }
        }
        if let Some(card) = &bot.character {
            crate::character_cards::validate_card(card)?;
        }
        let mut guard = self.bots.write().await;
        let mut next = guard.clone();
        if let Some(existing) = next.iter_mut().find(|b| b.email == bot.email) {
            if !bot.clear_api_key && bot.api_key.is_empty() && completion_url(&bot.url)? == completion_url(&existing.url)? { bot.api_key = existing.api_key.clone(); }
            bot.avatar_png = existing.avatar_png.clone();
            if bot.character.is_none() {
                bot.character = existing.character.clone();
            }
            *existing = bot;
        } else if next.len() >= MAX_BOTS {
            bail!("too many bots");
        } else {
            bot.avatar_png = None;
            next.push(bot);
        }
        self.persist(&next).await?;
        *guard = next;
        Ok(())
    }
    pub async fn set_character(
        &self,
        email: &str,
        character: Option<serde_json::Value>,
    ) -> Result<()> {
        if let Some(card) = &character {
            crate::character_cards::validate_card(card)?;
        }
        let email = crate::mail_server::normalize_recipient_alias(email);
        let mut guard = self.bots.write().await;
        let mut next = guard.clone();
        let bot = next
            .iter_mut()
            .find(|bot| bot.email == email)
            .context("Bot not found; save the bot first")?;
        bot.character = character;
        bot.avatar_png = None;
        self.persist(&next).await?;
        *guard = next;
        drop(guard);
        self.conversations
            .lock()
            .await
            .retain(|(_, b, _), _| b != &email);
        Ok(())
    }

    /// Install character and image together in the same atomic bot config update.
    pub async fn set_character_png(&self, email: &str, png: &[u8]) -> Result<serde_json::Value> {
        use base64::Engine;
        let card = crate::character_cards::import_png(png)?;
        let avatar = crate::character_cards::avatar_png(png)?;
        let email = crate::mail_server::normalize_recipient_alias(email);
        let mut guard = self.bots.write().await;
        let mut next = guard.clone();
        let bot = next.iter_mut().find(|bot| bot.email == email).context("Bot not found; save the bot first")?;
        bot.character = Some(card.clone());
        bot.avatar_png = Some(base64::engine::general_purpose::STANDARD.encode(avatar));
        self.persist(&next).await?;
        *guard = next;
        drop(guard);
        self.conversations.lock().await.retain(|(_, b, _), _| b != &email);
        Ok(card)
    }

    pub async fn remove(&self, email: &str) -> Result<()> {
        let email = crate::mail_server::normalize_recipient_alias(email);
        let mut guard = self.bots.write().await;
        let next: Vec<_> = guard.iter().filter(|b| b.email != email).cloned().collect();
        self.persist(&next).await?;
        *guard = next;
        self.conversations
            .lock()
            .await
            .retain(|(_, b, _), _| b != &email);
        Ok(())
    }
    async fn persist(&self, bots: &[BotConfig]) -> Result<()> {
        let data = serde_json::to_vec_pretty(bots)?;
        let temp = self.path.with_extension("json.tmp");
        use tokio::io::AsyncWriteExt;
        match tokio::fs::remove_file(&temp).await {
            Ok(()) => {},
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {},
            Err(e) => return Err(e.into()),
        }
        let mut options = tokio::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        options.mode(0o600);
        let mut file = options.open(&temp).await.context("opening bot configuration")?;
        file.write_all(&data).await.context("saving bot configuration")?;
        file.flush().await?;
        drop(file);
        tokio::fs::rename(temp, &self.path)
            .await
            .context("replacing bot configuration")
    }

    /// Separate short-lived contexts per transport/user/bot, with character and lore context.
    pub async fn reply(
        &self,
        bot_email: &str,
        user: &str,
        transport: &str,
        text: &str,
    ) -> Result<String> {
        self.reply_inner(bot_email, user, transport, text, None, None)
            .await
    }

    /// Each switchboard gets its own history and lifetime; a closed session cannot
    /// recreate history or deliver a late response to a new switchboard.
    pub async fn reply_in_messenger_session(
        &self,
        bot_email: &str,
        user: &str,
        text: &str,
        session_id: &str,
        active: &AtomicBool,
    ) -> Result<String> {
        self.reply_inner(
            bot_email,
            user,
            "messenger",
            text,
            Some(session_id),
            Some(active),
        )
        .await
    }

    pub async fn reset_messenger_session(&self, session_id: &str) {
        let scope = format!("messenger:{session_id}");
        self.conversations
            .lock()
            .await
            .retain(|(transport, _, _), _| transport != &scope);
    }

    async fn reply_inner(
        &self,
        bot_email: &str,
        user: &str,
        transport: &str,
        text: &str,
        scope: Option<&str>,
        active: Option<&AtomicBool>,
    ) -> Result<String> {
        let bot = self
            .get(bot_email)
            .await
            .context("bot no longer configured")?;
        let text: String = text.trim().chars().take(MAX_INPUT_CHARS).collect();
        if text.is_empty() {
            bail!("empty message");
        }
        let key = (
            scope
                .map(|id| format!("{transport}:{id}"))
                .unwrap_or_else(|| transport.to_owned()),
            bot.email.clone(),
            user.to_ascii_lowercase(),
        );
        let conversation = {
            let mut all = self.conversations.lock().await;
            if active.is_some_and(|active| !active.load(Ordering::Acquire)) {
                bail!("Messenger session closed");
            }
            if !all.contains_key(&key) && all.len() >= MAX_CONVERSATIONS {
                bail!("conversation capacity reached; restart RetroWeb to clear temporary history");
            }
            all.entry(key)
                .or_insert_with(|| Arc::new(Mutex::new(VecDeque::new())))
                .clone()
        };
        // Serialize turns of the same conversation without blocking other users or the network loop.
        let mut history = conversation.lock().await;
        let _permit = tokio::time::timeout(Duration::from_secs(90), self.slots.acquire()).await??;
        if active.is_some_and(|active| !active.load(Ordering::Acquire)) {
            bail!("Messenger session closed");
        }
        let current = ChatMessage {
            role: "user",
            content: text,
        };
        let scan: Vec<&str> = history
            .iter()
            .map(|message| message.content.as_str())
            .chain(std::iter::once(current.content.as_str()))
            .collect();
        let (system, post) =
            crate::character_cards::system_context(bot.character.as_ref(), transport, user, &scan);
        let mut messages = vec![ChatMessage {
            role: "system",
            content: system,
        }];
        messages.extend(history.iter().cloned());
        if let Some(content) = post {
            messages.push(ChatMessage {
                role: "system",
                content,
            });
        }
        messages.push(current);
        let mut body = serde_json::json!({"messages": messages, "stream": false});
        if !bot.model.is_empty() {
            body["model"] = serde_json::Value::String(bot.model.clone());
        }
        if let serde_json::Value::Object(overrides) = serde_json::to_value(&bot.sampling)? {
            body.as_object_mut().unwrap().extend(overrides);
        }
        let mut request = self.client.post(completion_url(&bot.url)?);
        if !bot.api_key.is_empty() { request = request.bearer_auth(&bot.api_key); }
        let response = request.json(&body)
            .send()
            .await
            .context("Chat Completions request failed")?
            .error_for_status()
            .context("Chat Completions returned an error")?;
        // Limit both the announced and actual body size, including streamed responses.
        if response.content_length().is_some_and(|n| n > 256_000) {
            bail!("Chat Completions response too large");
        }
        use futures_util::StreamExt;
        let mut stream = response.bytes_stream();
        let mut bytes = Vec::new();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk?;
            if bytes.len() + chunk.len() > 256_000 {
                bail!("Chat Completions response too large");
            }
            bytes.extend_from_slice(&chunk);
        }
        let json: serde_json::Value =
            serde_json::from_slice(&bytes).context("invalid Chat Completions response")?;
        let output: String = json
            .pointer("/choices/0/message/content")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .context("Chat Completions response has no text")?
            .chars()
            .take(MAX_RESPONSE_CHARS)
            .collect();
        history.push_back(messages.pop().unwrap());
        history.push_back(ChatMessage {
            role: "assistant",
            content: output.clone(),
        });
        while history.len() > MAX_TURNS * 2 {
            history.pop_front();
        }
        Ok(output)
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    pub(crate) async fn mock_server() -> (String, tokio::sync::mpsc::Receiver<serde_json::Value>) {
        mock_server_with_auth(None).await
    }

    async fn mock_server_with_auth(expected: Option<&'static str>) -> (String, tokio::sync::mpsc::Receiver<serde_json::Value>) {
        use tokio::io::{AsyncWriteExt, BufReader};
        use tokio::net::TcpListener;
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (tx, rx) = tokio::sync::mpsc::channel(16);
        tokio::spawn(async move {
            loop {
                let (socket, _) = listener.accept().await.unwrap();
                let tx = tx.clone();
                tokio::spawn(async move {
                    let (read, mut write) = socket.into_split();
                    let mut reader = BufReader::new(read);
                    let req = crate::http_wire::read_http_request(&mut reader)
                        .await
                        .unwrap()
                        .unwrap();
                    assert_eq!(req.raw_target, "/v1/chat/completions");
                    assert_eq!(req.headers.get("authorization").map(String::as_str), expected);
                    tx.send(serde_json::from_slice(&req.body).unwrap())
                        .await
                        .unwrap();
                    let body = r#"{"choices":[{"message":{"role":"assistant","content":"Hello from the bot!"}}]}"#;
                    write.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", body.len(), body).as_bytes()).await.unwrap();
                });
            }
        });
        (format!("http://{addr}"), rx)
    }

    #[tokio::test]
    async fn completion_request_optional_parameters() {
        let dir = std::env::temp_dir().join(format!("retroweb-bot-wire-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let service = BotService::new(&dir).unwrap();
        let (url, mut rx) = mock_server_with_auth(None).await;
        let mut bot: BotConfig = serde_json::from_value(serde_json::json!({"email":"wire@example.org","url":url})).unwrap();
        service.upsert(bot.clone()).await.unwrap();
        service.reply(&bot.email,"tester","test","Hello").await.unwrap();
        let body = rx.recv().await.unwrap();
        assert_eq!(body.as_object().unwrap().len(), 2);
        assert_eq!(body["stream"], false);
        let (url, mut rx) = mock_server_with_auth(Some("Bearer synthetic-wire-key")).await;
        bot.url = url;
        bot.api_key = "synthetic-wire-key".into();
        bot.sampling.temperature = Some(0.0);
        bot.sampling.top_p = Some(0.92);
        bot.sampling.top_k = Some(100);
        bot.sampling.banned_tokens = Some(vec!["test phrase".into()]);
        service.upsert(bot.clone()).await.unwrap();
        service.reply(&bot.email,"tester","test","Hello again").await.unwrap();
        let body = rx.recv().await.unwrap();
        assert_eq!(body["temperature"], 0.0);
        assert_eq!(body["top_p"], 0.92);
        assert_eq!(body["top_k"], 100);
        assert_eq!(body["banned_tokens"], serde_json::json!(["test phrase"]));
        assert!(!body.to_string().contains("synthetic-wire-key"));
        #[cfg(unix)] {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(dir.join("bots.json")).unwrap().permissions().mode() & 0o777, 0o600);
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn api_key_and_sampling_lifecycle() {
        let dir = std::env::temp_dir().join(format!("retroweb-bot-key-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let service = BotService::new(&dir).unwrap();
        let mut bot: BotConfig = serde_json::from_value(serde_json::json!({"email":"test@example.org","url":"http://localhost:5001"})).unwrap();
        assert_eq!(serde_json::to_value(&bot.sampling).unwrap(), serde_json::json!({}));
        bot.api_key = "synthetic-test-key".into();
        bot.sampling.temperature = Some(0.0);
        bot.sampling.top_k = Some(100);
        bot.sampling.banned_tokens = Some(vec!["test phrase".into(), " ".into()]);
        service.upsert(bot.clone()).await.unwrap();
        let saved = BotService::new(&dir).unwrap().get(&bot.email).await.unwrap();
        assert_eq!(saved.api_key, "synthetic-test-key");
        assert!(!format!("{:?}", saved).contains("synthetic-test-key"));
        assert_eq!(serde_json::to_value(&saved.sampling).unwrap(), serde_json::json!({"temperature":0.0,"top_k":100,"banned_tokens":["test phrase"]}));
        bot.api_key.clear();
        service.upsert(bot.clone()).await.unwrap();
        assert_eq!(service.get(&bot.email).await.unwrap().api_key, "synthetic-test-key");
        bot.api_key = "replacement-test-key".into();
        service.upsert(bot.clone()).await.unwrap();
        assert_eq!(service.get(&bot.email).await.unwrap().api_key, "replacement-test-key");
        bot.api_key.clear();
        bot.url = "http://localhost:5002".into();
        service.upsert(bot.clone()).await.unwrap();
        assert!(service.get(&bot.email).await.unwrap().api_key.is_empty());
        bot.api_key = "another-test-key".into();
        service.upsert(bot.clone()).await.unwrap();
        bot.api_key.clear();
        bot.clear_api_key = true;
        bot.sampling = Default::default();
        service.upsert(bot.clone()).await.unwrap();
        let saved = BotService::new(&dir).unwrap().get(&bot.email).await.unwrap();
        assert!(saved.api_key.is_empty());
        assert_eq!(serde_json::to_value(&saved.sampling).unwrap(), serde_json::json!({}));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn setup_api_requires_admin_and_persists_bot() {
        use crate::http_wire::{classify_target, ParsedRequest};
        let dir = std::env::temp_dir().join(format!(
            "retroweb-bot-api-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let mut cfg = crate::config::Config::default();
        cfg.data_dir = dir.to_string_lossy().into();
        cfg.admin_token = "test-admin".into();
        let state = crate::config::AppState::new(&cfg, reqwest::Client::new()).unwrap();
        let mut req = ParsedRequest {
            method: "POST".into(),
            raw_target: "/_api/bots".into(),
            version: "HTTP/1.1".into(),
            headers: Default::default(),
            body: br#"{"email":"demo@hotmail.com","url":"http://localhost:5001","model":""}"#
                .to_vec(),
            target: classify_target("POST", "/_api/bots"),
        };
        assert_eq!(
            crate::web_ui::handle_web_ui_or_api(&state, "/_api/bots", &req)
                .await
                .status,
            401
        );
        req.headers
            .insert("x-admin-token".into(), "test-admin".into());
        assert_eq!(
            crate::web_ui::handle_web_ui_or_api(&state, "/_api/bots", &req)
                .await
                .status,
            200
        );
        assert_eq!(
            BotService::new(&dir).unwrap().list().await[0].email,
            "demo@hotmail.com"
        );
        req.body = br#"{"email":"demo@hotmail.com","url":"http://localhost:5001","api_key":"synthetic-api-secret"}"#.to_vec();
        assert_eq!(crate::web_ui::handle_web_ui_or_api(&state, "/_api/bots", &req).await.status, 200);
        let mut get = req.clone();
        get.method = "GET".into();
        get.target = classify_target("GET", "/_api/bots");
        get.body.clear();
        let response = crate::web_ui::handle_web_ui_or_api(&state, "/_api/bots", &get).await;
        assert_eq!(response.status, 200);
        let text = String::from_utf8(response.body).unwrap();
        assert!(!text.contains("synthetic-api-secret"));
        assert!(text.contains("has_api_key"));
        let mut upload = req.clone();
        upload.headers.clear();
        upload.body = b"not a png".to_vec();
        assert_eq!(
            crate::web_ui::handle_web_ui_or_api(
                &state,
                "/_api/bots/card?email=demo%40hotmail.com",
                &upload
            )
            .await
            .status,
            401
        );
        upload
            .headers
            .insert("x-admin-token".into(), "test-admin".into());
        assert_eq!(
            crate::web_ui::handle_web_ui_or_api(
                &state,
                "/_api/bots/card?email=demo%40hotmail.com",
                &upload
            )
            .await
            .status,
            400
        );
        assert!(state
            .bots
            .get("demo@hotmail.com")
            .await
            .unwrap()
            .character
            .is_none());
        state
            .mail_store
            .register_account(
                "alice",
                crate::mail_server::MailProvider::Hotmail,
                "secret",
                "Alice",
            )
            .await
            .unwrap();
        req.body = br#"{"email":"alice@hotmail.com","url":"http://localhost:5001"}"#.to_vec();
        assert_eq!(
            crate::web_ui::handle_web_ui_or_api(&state, "/_api/bots", &req)
                .await
                .status,
            409
        );
        req.body = br#"{"email":"bad email","url":"http://localhost:5001"}"#.to_vec();
        assert_eq!(
            crate::web_ui::handle_web_ui_or_api(&state, "/_api/bots", &req)
                .await
                .status,
            400
        );
        drop(state);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn local_mail_bot_replies_and_keeps_short_per_sender_context() {
        let dir = std::env::temp_dir().join(format!(
            "retroweb-bot-mail-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let (url, mut requests) = mock_server().await;
        let bots = BotService::new(&dir).unwrap();
        bots.upsert(BotConfig { api_key: String::new(), clear_api_key: false, sampling: Default::default(), email: "Bot@hotmail.com".into(),
            url,
            model: "test-model".into(),
            character: None,
            avatar_png: None,
        })
        .await
        .unwrap();
        let store = crate::mail_server::MailStore::new_with_bots(&dir, Some(bots.clone())).unwrap();
        store
            .register_account(
                "alice",
                crate::mail_server::MailProvider::Hotmail,
                "secret",
                "Alice",
            )
            .await
            .unwrap();
        assert!(store
            .register_account(
                "bot",
                crate::mail_server::MailProvider::Hotmail,
                "secret",
                "Bot"
            )
            .await
            .is_err());
        for (subject, expected_count) in [("First", 2), ("Second", 4)] {
            assert_eq!(
                store
                    .deliver_message(
                        "alice@hotmail.com",
                        &["bot@hotmail.com".into()],
                        subject,
                        "How are you?",
                        None,
                        true
                    )
                    .await
                    .unwrap(),
                1
            );
            let req = tokio::time::timeout(Duration::from_secs(5), requests.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(req["model"], "test-model");
            assert_eq!(req["messages"].as_array().unwrap().len(), expected_count);
            assert!(
                req["messages"].as_array().unwrap().last().unwrap()["content"]
                    .as_str()
                    .unwrap()
                    .contains(subject)
            );
            // Wait for the reply before sending the next email.
            let expected_inbox = if subject == "First" { 2 } else { 3 };
            for _ in 0..100 {
                if store
                    .list_folder_messages("alice@hotmail.com", "INBOX")
                    .await
                    .len()
                    >= expected_inbox
                {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        }
        let inbox = store
            .list_folder_messages("alice@hotmail.com", "INBOX")
            .await;
        assert_eq!(
            inbox
                .iter()
                .filter(|m| m.from == "bot@hotmail.com" && m.body_text == "Hello from the bot!")
                .count(),
            2
        );
        assert_eq!(
            store
                .deliver_message(
                    "unknown@example.com",
                    &["bot@hotmail.com".into()],
                    "x",
                    "hello",
                    None,
                    false
                )
                .await
                .unwrap(),
            0
        );
        assert!(
            tokio::time::timeout(Duration::from_millis(50), requests.recv())
                .await
                .is_err()
        );
        let reloaded = BotService::new(&dir).unwrap();
        assert_eq!(reloaded.list().await[0].email, "bot@hotmail.com");
        reloaded.remove("bot@hotmail.com").await.unwrap();
        assert!(BotService::new(&dir).unwrap().list().await.is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn card_context_is_persisted_and_conversations_are_isolated_and_reset() {
        let dir = std::env::temp_dir().join(format!(
            "retroweb-card-context-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let (url, mut requests) = mock_server().await;
        let bots = BotService::new(&dir).unwrap();
        bots.upsert(BotConfig { api_key: String::new(), clear_api_key: false, sampling: Default::default(), email: "card@hotmail.com".into(),
            url: url.clone(),
            model: String::new(),
            character: None,
            avatar_png: None,
        })
        .await
        .unwrap();
        let card = serde_json::json!({"spec":"chara_card_v2", "data":{"name":"Ada", "description":"{{char}} meets {{user}}", "post_history_instructions":"stay kind", "character_book":{"scan_depth":1,"entries":[{"keys":["moon"],"content":"MOON LORE","enabled":true}]}}});
        bots.set_character("card@hotmail.com", Some(card.clone()))
            .await
            .unwrap();
        bots.reply("card@hotmail.com", "alice", "messenger", "moon")
            .await
            .unwrap();
        let first = requests.recv().await.unwrap();
        assert!(first["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("MOON LORE"));
        assert_eq!(first["messages"][1]["content"], "stay kind");
        bots.reply("card@hotmail.com", "alice", "messenger", "hello")
            .await
            .unwrap();
        let second = requests.recv().await.unwrap();
        assert!(!second["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("MOON LORE"));
        assert_eq!(second["messages"].as_array().unwrap().len(), 5);
        bots.reply("card@hotmail.com", "bob", "messenger", "hi")
            .await
            .unwrap();
        let bob = requests.recv().await.unwrap();
        assert_eq!(bob["messages"].as_array().unwrap().len(), 3);
        assert!(bob["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("Ada meets bob"));
        bots.reply("card@hotmail.com", "alice", "email", "hi")
            .await
            .unwrap();
        let email = requests.recv().await.unwrap();
        assert_eq!(email["messages"].as_array().unwrap().len(), 3);
        assert!(email["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("email reply"));
        bots.upsert(BotConfig { api_key: String::new(), clear_api_key: false, sampling: Default::default(), email: "card@hotmail.com".into(),
            url,
            model: "changed".into(),
            character: None,
            avatar_png: None,
        })
        .await
        .unwrap();
        let reopened = BotService::new(&dir).unwrap();
        assert_eq!(
            reopened.get("card@hotmail.com").await.unwrap().character,
            Some(card)
        );
        bots.set_character("card@hotmail.com", None).await.unwrap();
        bots.reply("card@hotmail.com", "alice", "messenger", "hello again")
            .await
            .unwrap();
        let after = requests.recv().await.unwrap();
        assert_eq!(after["messages"].as_array().unwrap().len(), 2);
        assert!(!after["messages"][0]["content"]
            .as_str()
            .unwrap()
            .contains("Ada"));
        assert!(BotService::new(&dir)
            .unwrap()
            .get("card@hotmail.com")
            .await
            .unwrap()
            .character
            .is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn messenger_session_reset_is_isolated_and_blocks_late_tasks() {
        let dir = std::env::temp_dir().join(format!(
            "retroweb-sb-context-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let (url, mut requests) = mock_server().await;
        let bots = BotService::new(&dir).unwrap();
        bots.upsert(BotConfig { api_key: String::new(), clear_api_key: false, sampling: Default::default(), email: "bot@hotmail.com".into(),
            url,
            model: String::new(),
            character: None,
            avatar_png: None,
        })
        .await
        .unwrap();
        let a = AtomicBool::new(true);
        let b = AtomicBool::new(true);
        bots.reply_in_messenger_session("bot@hotmail.com", "alice", "one", "a", &a)
            .await
            .unwrap();
        assert_eq!(
            requests.recv().await.unwrap()["messages"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        bots.reply_in_messenger_session("bot@hotmail.com", "alice", "two", "a", &a)
            .await
            .unwrap();
        assert_eq!(
            requests.recv().await.unwrap()["messages"]
                .as_array()
                .unwrap()
                .len(),
            4
        );
        bots.reply_in_messenger_session("bot@hotmail.com", "alice", "fresh", "b", &b)
            .await
            .unwrap();
        assert_eq!(
            requests.recv().await.unwrap()["messages"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        bots.reply("bot@hotmail.com", "alice", "email", "mail")
            .await
            .unwrap();
        requests.recv().await.unwrap();
        a.store(false, Ordering::Release);
        bots.reset_messenger_session("a").await;
        assert!(bots
            .reply_in_messenger_session("bot@hotmail.com", "alice", "late", "a", &a)
            .await
            .is_err());
        assert!(!bots
            .conversations
            .lock()
            .await
            .keys()
            .any(|(transport, _, _)| transport == "messenger:a"));
        bots.reply_in_messenger_session("bot@hotmail.com", "alice", "next", "b", &b)
            .await
            .unwrap();
        assert_eq!(
            requests.recv().await.unwrap()["messages"]
                .as_array()
                .unwrap()
                .len(),
            4
        );
        bots.reply("bot@hotmail.com", "alice", "email", "mail again")
            .await
            .unwrap();
        assert_eq!(
            requests.recv().await.unwrap()["messages"]
                .as_array()
                .unwrap()
                .len(),
            4
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn resolves_urls_and_rejects_credentials() {
        assert_eq!(
            completion_url("http://localhost:5001").unwrap(),
            "http://localhost:5001/v1/chat/completions"
        );
        assert_eq!(
            completion_url("http://localhost:5001/v1/").unwrap(),
            "http://localhost:5001/v1/chat/completions"
        );
        assert_eq!(
            completion_url("http://localhost:5001/v1/chat/completions").unwrap(),
            "http://localhost:5001/v1/chat/completions"
        );
        assert!(completion_url("http://user:pass@localhost:5001").is_err());
    }
}
