//! PNG character-card import and bounded character/lore context construction.
use anyhow::{bail, Context, Result};
use base64::Engine;
use serde_json::Value;

const MAX_PNG: usize = 15 * 1024 * 1024;
const MAX_CARD: usize = 1024 * 1024;
const MAX_ENTRIES: usize = 256;
const MAX_KEYS: usize = 32;
const MAX_FIELD_CHARS: usize = 12_000;
const MAX_LORE_CHARS: usize = 24_000;
const MAX_SCAN_DEPTH: usize = 25;

pub const MSN_INSTRUCTIONS: &str = "You are writing one reply in an MSN Messenger conversation. Reply naturally and concisely as the character when one is provided; output only the message to send, without a speaker label. Unicode emoji are not supported by this client: do not use emoji. Most messages should contain no emoticon. Do not add an emoticon by default, as a routine sign-off, or simply to seem friendly. Use a classic MSN emoticon only occasionally, when it genuinely adds a stronger emotional reaction, such as laughing at a joke or feeling especially happy. Plain text is normal, and several messages in a row without an emoticon are perfectly natural. When an emoticon is truly appropriate, you may use these built-in MSN Messenger shortcuts: :) smile, :( sad, ;) wink, :D laugh, :P tongue, :O surprised, :S confused, :$ embarrassed, :@ angry, (H) cool, (A) angel, (6) devil, (Y) thumbs up, (N) thumbs down, (L) heart, (U) broken heart, (K) kiss, (F) rose, (W) wilted rose, (G) gift, (B) beer, (D) drink, (8) music, (C) coffee, (*) star, (@) cat and (&) dog. Do not invent shortcuts or force an emoticon into a reply.";
pub const EMAIL_INSTRUCTIONS: &str = "You are writing an email reply. Reply naturally as the character when one is provided. Output only the body of the reply, without email headers or a speaker label.";

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xedb88320 & (0u32.wrapping_sub(crc & 1)));
        }
    }
    !crc
}

/// Validate the PNG chunks and extract the preferred V3 or V2/V1 character JSON.
pub fn import_png(png: &[u8]) -> Result<Value> {
    if png.len() > MAX_PNG {
        bail!("PNG is larger than 15 MiB");
    }
    if !png.starts_with(b"\x89PNG\r\n\x1a\n") {
        bail!("Choose a PNG character card");
    }
    let (mut p, mut v2, mut v3, mut chunks, mut image, mut end) =
        (8usize, None, None, 0usize, false, false);
    while p < png.len() {
        if p + 12 > png.len() {
            bail!("Truncated PNG chunk");
        }
        let n = u32::from_be_bytes(png[p..p + 4].try_into()?) as usize;
        let stop = p
            .checked_add(12)
            .and_then(|v| v.checked_add(n))
            .context("Invalid PNG chunk length")?;
        if stop > png.len() {
            bail!("Truncated PNG chunk");
        }
        let kind = &png[p + 4..p + 8];
        let data = &png[p + 8..p + 8 + n];
        let crc = u32::from_be_bytes(png[p + 8 + n..stop].try_into()?);
        if crc32(&png[p + 4..p + 8 + n]) != crc {
            bail!("PNG chunk checksum is invalid");
        }
        if chunks == 0 && (kind != b"IHDR" || n != 13) {
            bail!("Invalid PNG header");
        }
        chunks += 1;
        if kind == b"IDAT" {
            image = true;
        }
        if kind == b"tEXt" {
            if let Some(i) = data.iter().position(|&b| b == 0) {
                let target = match &data[..i] {
                    b"ccv3" => Some(&mut v3),
                    b"chara" | b"Chara" => Some(&mut v2),
                    _ => None,
                };
                if let Some(slot) = target {
                    if slot.is_some() {
                        bail!("Duplicate character metadata in PNG");
                    }
                    if data.len() - i - 1 > (MAX_CARD * 4 / 3 + 8) {
                        bail!("Character metadata is too large");
                    }
                    let decoded = base64::engine::general_purpose::STANDARD
                        .decode(&data[i + 1..])
                        .context("Invalid base64 in character metadata")?;
                    if decoded.len() > MAX_CARD {
                        bail!("Character metadata is too large");
                    }
                    *slot = Some(decoded);
                }
            }
        }
        p = stop;
        if kind == b"IEND" {
            if n != 0 {
                bail!("Invalid PNG ending");
            }
            // Hybrid PNG/ZIP cards can carry an archive after the PNG ends.
            // Only the PNG portion is parsed and validated; trailing data is ignored.
            end = true;
            break;
        }
    }
    if !image || !end {
        bail!("PNG is missing image data or ending");
    }
    let bytes = v3
        .or(v2)
        .context("PNG has no character card metadata (chara or ccv3)")?;
    let card: Value = serde_json::from_slice(&bytes).context("Invalid character card JSON")?;
    validate_card(&card)?;
    Ok(card)
}

/// Render only the visible card art; never transmit character metadata or a ZIP trailer.
pub fn avatar_png(png: &[u8]) -> Result<Vec<u8>> {
    use std::io::Cursor;
    let reader = image::ImageReader::with_format(Cursor::new(png), image::ImageFormat::Png);
    let (width, height) = reader.into_dimensions().context("reading card image dimensions")?;
    if width == 0 || height == 0 || width > 4096 || height > 4096 || u64::from(width) * u64::from(height) > 16_000_000 {
        bail!("Card image dimensions are too large for an avatar");
    }
    let mut reader = image::ImageReader::with_format(Cursor::new(png), image::ImageFormat::Png);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    limits.max_alloc = Some(128 * 1024 * 1024);
    reader.limits(limits);
    let image = reader.decode().context("decoding card image")?;
    let resized = image.resize_to_fill(96, 96, image::imageops::FilterType::Triangle);
    let mut output = Cursor::new(Vec::new());
    resized.write_to(&mut output, image::ImageFormat::Png).context("encoding avatar")?;
    Ok(output.into_inner())
}

fn data(card: &Value) -> &Value {
    card.get("data").filter(|d| d.is_object()).unwrap_or(card)
}
fn field<'a>(data: &'a Value, key: &str) -> &'a str {
    data.get(key).and_then(Value::as_str).unwrap_or("")
}

pub fn validate_card(card: &Value) -> Result<()> {
    if !card.is_object() {
        bail!("Character card must be an object");
    }
    if let Some(spec) = card.get("spec") {
        if !matches!(spec.as_str(), Some("chara_card_v2" | "chara_card_v3")) {
            bail!("Unsupported character card version");
        }
        if !card.get("data").is_some_and(Value::is_object) {
            bail!("Character card has no data object");
        }
    }
    let d = data(card);
    if field(d, "name").trim().is_empty() {
        bail!("Character card must have a name");
    }
    for key in [
        "name",
        "description",
        "personality",
        "scenario",
        "first_mes",
        "mes_example",
        "system_prompt",
        "post_history_instructions",
    ] {
        if d.get(key).is_some_and(|v| !v.is_string()) {
            bail!("Character field {key} must be text");
        }
        if field(d, key).chars().count() > MAX_FIELD_CHARS {
            bail!("Character field {key} is too long");
        }
    }
    if let Some(book) = d.get("character_book").filter(|x| !x.is_null()) {
        validate_book(book)?;
    }
    Ok(())
}
fn validate_book(book: &Value) -> Result<()> {
    let entries = book
        .get("entries")
        .and_then(Value::as_array)
        .context("Lorebook must contain an entries array")?;
    if entries.len() > MAX_ENTRIES {
        bail!("Lorebook has too many entries (maximum {MAX_ENTRIES})");
    }
    for entry in entries {
        if !entry.is_object() || !entry.get("content").is_some_and(Value::is_string) {
            bail!("Invalid lorebook entry");
        }
        if field(entry, "content").chars().count() > MAX_FIELD_CHARS {
            bail!("Lorebook entry is too long");
        }
        for key in ["keys", "secondary_keys"] {
            if let Some(value) = entry.get(key) {
                let arr = value.as_array().context("Lorebook keys must be an array")?;
                if arr.len() > MAX_KEYS
                    || arr
                        .iter()
                        .any(|x| !x.is_string() || x.as_str().unwrap().len() > 256)
                {
                    bail!("Invalid lorebook keys");
                }
            }
        }
    }
    Ok(())
}

pub fn name(card: &Value) -> &str {
    field(data(card), "name")
}
pub fn warnings(card: &Value) -> Vec<&'static str> {
    let d = data(card);
    let mut warnings = Vec::new();
    if field(card, "spec") == "chara_card_v3" {
        warnings.push("V3 assets, macros other than {{char}}/{{user}}/{{original}}, and lore decorators are not supported.");
    }
    if d.get("assets")
        .and_then(Value::as_array)
        .is_some_and(|a| !a.is_empty())
    {
        warnings.push("Embedded V3 assets are not used; the card's visible PNG is used for the display picture.");
    }
    warnings
}
fn expand(text: &str, char_name: &str, user: &str, original: &str) -> String {
    text.replace("{{char}}", char_name)
        .replace("{{user}}", user)
        .replace("{{original}}", original)
}
fn matches_any(entry: &Value, key_field: &str, text: &str) -> bool {
    let case_sensitive = entry
        .get("case_sensitive")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let regex = entry
        .get("use_regex")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    entry
        .get(key_field)
        .and_then(Value::as_array)
        .is_some_and(|keys| {
            keys.iter()
                .filter_map(Value::as_str)
                .filter(|s| !s.is_empty())
                .any(|key| {
                    if regex {
                        // Recognize common /pattern/i form as well as a raw regex. Compiled size is bounded.
                        let (pattern, insensitive) = if let Some(rest) = key.strip_prefix('/') {
                            if let Some((p, flags)) = rest.rsplit_once('/') {
                                (p, flags.contains('i') || !case_sensitive)
                            } else {
                                (key, !case_sensitive)
                            }
                        } else {
                            (key, !case_sensitive)
                        };
                        let pattern = if insensitive {
                            format!("(?i:{pattern})")
                        } else {
                            pattern.to_string()
                        };
                        regex_automata::meta::Regex::builder()
                            .configure(
                                regex_automata::meta::Regex::config()
                                    .nfa_size_limit(Some(128 * 1024)),
                            )
                            .build(&pattern)
                            .map(|r| r.is_match(text.as_bytes()))
                            .unwrap_or(false)
                    } else if case_sensitive {
                        text.contains(key)
                    } else {
                        text.to_lowercase().contains(&key.to_lowercase())
                    }
                })
        })
}

/// History is chronological, includes the current user message, and excludes system messages.
pub fn system_context(
    card: Option<&Value>,
    transport: &str,
    user: &str,
    history: &[&str],
) -> (String, Option<String>) {
    let base = if transport == "messenger" {
        MSN_INSTRUCTIONS
    } else {
        EMAIL_INSTRUCTIONS
    };
    let Some(card) = card else {
        return (base.to_string(), None);
    };
    let d = data(card);
    let char_name = field(d, "name");
    let expanded = |s: &str| expand(s, char_name, user, base);
    let mut before = Vec::new();
    let mut after = Vec::new();
    if let Some(book) = d.get("character_book") {
        if let Some(entries) = book.get("entries").and_then(Value::as_array) {
            let depth = book
                .get("scan_depth")
                .and_then(Value::as_u64)
                .unwrap_or(6)
                .min(MAX_SCAN_DEPTH as u64) as usize;
            let recent = history
                .iter()
                .rev()
                .take(depth)
                .rev()
                .copied()
                .collect::<Vec<_>>()
                .join("\n");
            let mut active = vec![false; entries.len()];
            let recursive = book
                .get("recursive_scanning")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let mut scan = recent;
            // Fixed point, bounded by the number of entries; active lore never scans other chats.
            for _ in 0..=entries.len().min(16) {
                let mut changed = false;
                for (i, e) in entries.iter().enumerate() {
                    if active[i] || !e.get("enabled").and_then(Value::as_bool).unwrap_or(true) {
                        continue;
                    }
                    let is_constant = e.get("constant").and_then(Value::as_bool).unwrap_or(false);
                    let matched = matches_any(e, "keys", &scan)
                        && (!e.get("selective").and_then(Value::as_bool).unwrap_or(false)
                            || matches_any(e, "secondary_keys", &scan));
                    if is_constant || matched {
                        active[i] = true;
                        changed = true;
                    }
                }
                if !recursive || !changed {
                    break;
                }
                scan = history
                    .iter()
                    .rev()
                    .take(depth)
                    .rev()
                    .copied()
                    .collect::<Vec<_>>()
                    .join("\n");
                for (e, yes) in entries.iter().zip(&active) {
                    if *yes {
                        scan.push('\n');
                        scan.push_str(field(e, "content"));
                    }
                }
                if scan.len() > 128_000 {
                    let mut end = 128_000;
                    while !scan.is_char_boundary(end) {
                        end -= 1;
                    }
                    scan.truncate(end);
                }
            }
            let mut selected: Vec<(usize, &Value)> = entries
                .iter()
                .enumerate()
                .filter(|(i, _)| active[*i])
                .collect();
            // Prefer higher priority when choosing entries within the conservative approximate budget.
            selected.sort_by_key(|(i, e)| {
                (
                    std::cmp::Reverse(e.get("priority").and_then(Value::as_i64).unwrap_or(0)),
                    *i,
                )
            });
            let budget = book
                .get("token_budget")
                .and_then(Value::as_u64)
                .map(|n| n.saturating_mul(4).min(MAX_LORE_CHARS as u64) as usize)
                .unwrap_or(MAX_LORE_CHARS);
            let mut used = 0usize;
            selected.retain(|(_, e)| {
                let len = field(e, "content").chars().count();
                if used.saturating_add(len) > budget {
                    false
                } else {
                    used += len;
                    true
                }
            });
            selected.sort_by_key(|(i, e)| {
                (
                    e.get("insertion_order")
                        .and_then(Value::as_i64)
                        .unwrap_or(0),
                    *i,
                )
            });
            for (_, e) in selected {
                let content = field(e, "content")
                    .lines()
                    .filter(|line| !line.trim_start().starts_with("@@"))
                    .collect::<Vec<_>>()
                    .join("\n");
                let text = expanded(content.trim());
                if e.get("position").and_then(Value::as_str) == Some("before_char") {
                    before.push(text);
                } else {
                    after.push(text);
                }
            }
        }
    }
    let mut prompt = base.to_string();
    if !before.is_empty() {
        prompt.push_str("\n\nRelevant lore (before character):\n");
        prompt.push_str(&before.join("\n\n"));
    }
    prompt.push_str("\n\nCharacter information:\nName: ");
    prompt.push_str(char_name);
    for (key, label) in [
        ("description", "Description"),
        ("personality", "Personality"),
        ("scenario", "Scenario"),
        (
            "first_mes",
            "Example opening (context only; do not send it automatically)",
        ),
        ("mes_example", "Example dialogue"),
        ("system_prompt", "Character instructions"),
    ] {
        let value = field(d, key);
        if !value.trim().is_empty() {
            prompt.push_str("\n\n");
            prompt.push_str(label);
            prompt.push_str(":\n");
            prompt.push_str(&expanded(value));
        }
    }
    if !after.is_empty() {
        prompt.push_str("\n\nRelevant lore:\n");
        prompt.push_str(&after.join("\n\n"));
    }
    let post = field(d, "post_history_instructions");
    (
        prompt,
        if post.trim().is_empty() {
            None
        } else {
            Some(expanded(post))
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn chunk(kind: &[u8; 4], data: &[u8]) -> Vec<u8> {
        let mut result = (data.len() as u32).to_be_bytes().to_vec();
        result.extend_from_slice(kind);
        result.extend_from_slice(data);
        result.extend_from_slice(&crc32(&result[4..]).to_be_bytes());
        result
    }
    fn png(chunks: Vec<(&[u8; 4], Vec<u8>)>) -> Vec<u8> {
        let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
        out.extend(chunk(b"IHDR", &[0, 0, 0, 1, 0, 0, 0, 1, 8, 2, 0, 0, 0]));
        for (kind, data) in chunks {
            out.extend(chunk(kind, &data));
        }
        out.extend(chunk(b"IDAT", &[1]));
        out.extend(chunk(b"IEND", &[]));
        out
    }
    fn metadata(key: &str, card: &Value) -> Vec<u8> {
        format!(
            "{key}\0{}",
            base64::engine::general_purpose::STANDARD.encode(serde_json::to_vec(card).unwrap())
        )
        .into_bytes()
    }
    fn card() -> Value {
        json!({"spec":"chara_card_v2", "spec_version":"2.0", "data":{
            "name":"Ada", "description":"{{char}} knows {{user}}", "personality":"kind", "scenario":"online", "first_mes":"first line", "mes_example":"example line", "creator_notes":"never include creator notes", "system_prompt":"{{original}} Speak gently", "post_history_instructions":"Remember {{char}}", "character_book":{"scan_depth":2,"entries":[
            {"keys":["island"], "content":"ISLAND LORE", "enabled":true,"insertion_order":20},
            {"keys":["ocean"], "secondary_keys":["storm"], "selective":true, "content":"STORM LORE", "enabled":true,"insertion_order":10,"position":"before_char"},
            {"keys":[], "constant":true,"content":"CONSTANT LORE","enabled":true,"insertion_order":1},
            {"keys":["island"],"content":"DISABLED LORE","enabled":false,"insertion_order":0}
        ]}}})
    }
    #[test]
    fn png_v2_v3_preference_and_corruption() {
        let a = card();
        let mut b = card();
        b["spec"] = json!("chara_card_v3");
        b["data"]["name"] = json!("V3 wins");
        let file = png(vec![
            (b"tEXt", metadata("chara", &a)),
            (b"tEXt", metadata("ccv3", &b)),
        ]);
        assert_eq!(name(&import_png(&file).unwrap()), "V3 wins");
        let v2 = png(vec![(b"tEXt", metadata("chara", &a))]);
        assert_eq!(import_png(&v2).unwrap(), a);
        let mut broken = v2;
        broken[30] ^= 1;
        assert!(import_png(&broken).is_err());
        assert!(import_png(b"not PNG").is_err());
        assert!(import_png(&png(vec![])).is_err());
        assert!(import_png(&png(vec![(b"tEXt", b"chara\0not-base64".to_vec())])).is_err());
    }
    #[test]
    fn png_card_with_appended_zip_data_is_accepted_but_png_validation_remains() {
        let original = card();
        let valid_png = png(vec![(b"tEXt", metadata("chara", &original))]);
        // Valid empty ZIP end-of-central-directory, appended to a complete PNG.
        let mut hybrid = valid_png.clone();
        hybrid.extend_from_slice(b"PK\x05\x06\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0");
        assert_eq!(import_png(&hybrid).unwrap(), original);
        let mut corrupt = hybrid.clone();
        corrupt[30] ^= 1;
        assert!(import_png(&corrupt).is_err());
        let mut invalid_iend = valid_png[..valid_png.len() - 12].to_vec();
        invalid_iend.extend(chunk(b"IEND", b"not empty"));
        invalid_iend.extend_from_slice(b"PK\x05\x06");
        assert!(import_png(&invalid_iend).is_err());
        assert!(import_png(&valid_png[..valid_png.len() - 12]).is_err());
        let mut too_large = valid_png;
        too_large.resize(MAX_PNG + 1, 0);
        assert!(import_png(&too_large).is_err());
    }

    #[test]
    fn context_selects_recent_lore_and_protects_transport_prompt() {
        let c = card();
        let (p, post) = system_context(
            Some(&c),
            "messenger",
            "alice",
            &["island", "unrelated", "ocean storm"],
        );
        assert!(p.contains("emoji are not supported"));
        assert!(p.contains("Ada knows alice"));
        assert!(!p.contains("ISLAND LORE"));
        assert!(!p.contains("DISABLED LORE"));
        assert!(p.contains("CONSTANT LORE"));
        assert!(p.contains("STORM LORE"));
        assert!(p.find("STORM LORE").unwrap() < p.find("Character information").unwrap());
        assert!(!p.contains("never include creator notes"));
        assert!(p.contains("first line"));
        assert_eq!(post.as_deref(), Some("Remember Ada"));
        let (p, _) = system_context(Some(&c), "email", "bob", &["island"]);
        assert!(p.contains("email reply"));
        assert!(!p.contains("emoji are not supported"));
        assert!(p.contains("ISLAND LORE"));
        let (p, _) = system_context(Some(&c), "messenger", "bob", &["ocean without secondary"]);
        assert!(!p.contains("STORM LORE"));
    }
    #[test]
    fn lore_regex_recursive_and_budget() {
        let c = json!({"name":"Ada","character_book":{"recursive_scanning":true,"scan_depth":3,"token_budget":100,"entries":[
            {"keys":["moon"],"content":"silver key", "enabled":true},
            {"keys":["silver key"],"content":"RECURSIVE MATCH", "enabled":true},
            {"keys":["/sta[rz]/i"],"use_regex":true,"content":"REGEX MATCH", "enabled":true}
        ]}});
        let (p, _) = system_context(Some(&c), "messenger", "u", &["MOON and STAR"]);
        assert!(p.contains("RECURSIVE MATCH"));
        assert!(p.contains("REGEX MATCH"));
        let mut limited = c.clone();
        limited["character_book"]["token_budget"] = json!(0);
        let (p, _) = system_context(Some(&limited), "messenger", "u", &["moon"]);
        assert!(!p.contains("silver key"));
        let mut no_recur = c;
        no_recur["character_book"]["recursive_scanning"] = json!(false);
        let (p, _) = system_context(Some(&no_recur), "messenger", "u", &["moon"]);
        assert!(!p.contains("RECURSIVE MATCH"));
    }
}
