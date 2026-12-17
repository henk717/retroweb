//! Preserve server-supplied download names, including a fallback for old clients.

/// Return a safe header value. A modern `filename*` with no legacy `filename`
/// gets an ASCII fallback so older browsers can offer a meaningful name. Keep
/// the original extended parameter for modern clients. Do not change an
/// explicitly supplied legacy filename or invent one from the request URL.
pub(crate) fn compatible_disposition(value: &str) -> Option<String> {
    let value = value.trim();
    if value.is_empty() || value.len() > 8192 || value.chars().any(|c| c.is_control() && c != '\t') {
        return None;
    }
    let parts = split_parameters(value);
    let mut has_plain = false;
    let mut extended = None;
    for part in parts.iter().skip(1) {
        if let Some((name, val)) = part.trim().split_once('=') {
            if name.trim().eq_ignore_ascii_case("filename") {
                has_plain = true;
            } else if name.trim().eq_ignore_ascii_case("filename*") && extended.is_none() {
                extended = decode_extended_filename(val.trim());
            }
        }
    }
    if has_plain {
        return Some(value.to_string());
    }
    if let Some(name) = extended.and_then(|s| legacy_filename(&s)) {
        let first = parts.first().copied().unwrap_or("").trim();
        if first.is_empty() { return None; }
        let suffix = &value[first.len()..];
        return Some(format!("{first}; filename=\"{name}\"{suffix}"));
    }
    Some(value.to_string())
}

pub(crate) fn is_attachment(value: Option<&str>) -> bool {
    value.and_then(|v| v.split(';').next()).is_some_and(|v| v.trim().eq_ignore_ascii_case("attachment"))
}

fn split_parameters(value: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut quoted = false;
    let mut escaped = false;
    for (i, c) in value.char_indices() {
        if escaped { escaped = false; continue; }
        if quoted && c == '\\' { escaped = true; continue; }
        if c == '"' { quoted = !quoted; }
        else if c == ';' && !quoted { parts.push(&value[start..i]); start = i + 1; }
    }
    parts.push(&value[start..]);
    parts
}

fn decode_extended_filename(value: &str) -> Option<String> {
    let mut p = value.splitn(3, '\'');
    let charset = p.next()?;
    let _language = p.next()?;
    let encoded = p.next()?;
    let mut bytes = Vec::new();
    let mut it = encoded.bytes();
    while let Some(b) = it.next() {
        if b == b'%' {
            let a = (it.next()? as char).to_digit(16)?;
            let b = (it.next()? as char).to_digit(16)?;
            bytes.push((a * 16 + b) as u8);
        } else { bytes.push(b); }
    }
    if charset.eq_ignore_ascii_case("utf-8") {
        String::from_utf8(bytes).ok()
    } else if charset.eq_ignore_ascii_case("iso-8859-1") {
        Some(bytes.into_iter().map(char::from).collect())
    } else { None }
}

fn legacy_filename(value: &str) -> Option<String> {
    // Never synthesize a path or emit controls/quotes into a header.
    let base = value.rsplit(['/', '\\']).next()?.trim();
    let clean: String = base.chars().map(|c| {
        if c.is_ascii_alphanumeric() || matches!(c, ' ' | '.' | '_' | '-' | '(' | ')' | '[' | ']') { c } else { '_' }
    }).collect();
    let clean = clean.trim_matches([' ', '.']);
    if clean.is_empty() { return None; }
    // Keep a short extension when truncating, useful to legacy download dialogs.
    if clean.len() <= 180 { return Some(clean.to_string()); }
    let ext = clean.rfind('.').map(|i| &clean[i..]).filter(|s| s.len() <= 16).unwrap_or("");
    Some(format!("{}{ext}", &clean[..180 - ext.len()]))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserves_server_filenames_and_quoted_semicolons() {
        for s in [r#"attachment; filename="right-name.zip""#, r#"inline; filename="semi;colon.txt""#, "attachment; filename=game.exe"] {
            assert_eq!(compatible_disposition(s).as_deref(), Some(s));
        }
    }
    #[test]
    fn supplies_legacy_fallback_without_removing_extended_name() {
        let s = "attachment; filename*=UTF-8''caf%C3%A9%20setup.zip";
        assert_eq!(compatible_disposition(s).unwrap(), "attachment; filename=\"caf_ setup.zip\"; filename*=UTF-8''caf%C3%A9%20setup.zip");
        let both = "attachment; filename=\"cafe.zip\"; filename*=UTF-8''caf%C3%A9.zip";
        assert_eq!(compatible_disposition(both).as_deref(), Some(both));
        assert_eq!(compatible_disposition("attachment; filename*=UTF-8''..%2Fgame.exe").unwrap(), "attachment; filename=\"game.exe\"; filename*=UTF-8''..%2Fgame.exe");
        assert_eq!(compatible_disposition("attachment; filename*=ISO-8859-1''caf%E9.zip").unwrap(), "attachment; filename=\"caf_.zip\"; filename*=ISO-8859-1''caf%E9.zip");
    }
    #[test]
    fn leaves_unsupported_extended_values_alone_and_rejects_injection() {
        for s in ["attachment; filename*=UTF-8''broken%ZZ", "attachment; filename*=unknown''name.txt"] {
            assert_eq!(compatible_disposition(s).as_deref(), Some(s));
        }
        assert!(compatible_disposition("attachment; filename=x\r\nX-Evil: yes").is_none());
        assert!(is_attachment(Some("AttAchment; filename=foo")));
        assert!(!is_attachment(Some("inline; filename=foo")));
        let long = format!("attachment; filename*=UTF-8''{}.zip", "a".repeat(200));
        assert!(compatible_disposition(&long).unwrap().contains(&format!("{}.zip\"", "a".repeat(176))));
    }
}
