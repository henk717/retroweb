//! Select the default Wayback year from a browser's reported OS.
//! User-Agent is only a hint; do not guess an OS for unrecognised clients.

pub(crate) fn windows_archive_year(user_agent: Option<&str>) -> Option<&'static str> {
    let ua = user_agent?.to_ascii_lowercase();
    // NT tokens are more specific than generic Windows or Win32 tokens.
    if let Some(pos) = ua.find("windows nt ").or_else(|| ua.find("winnt")) {
        let tail = if ua[pos..].starts_with("windows nt ") { &ua[pos + 11..] } else { ua[pos + 5..].trim_start() };
        let version: String = tail.chars().take_while(|c| c.is_ascii_digit() || *c == '.').collect();
        let mut pieces = version.split('.');
        let major = pieces.next()?.parse::<u32>().ok()?;
        let minor = pieces.next().and_then(|v| v.parse::<u32>().ok()).unwrap_or(0);
        return match (major, minor) {
            (0..=4, _) => Some("1996"),
            (5, 0) => Some("1999"),
            // NT 5.2 identifies both XP x64 and Server 2003; user-agent alone
            // cannot reliably distinguish them, so treat it as the XP family.
            (5, _) => Some("2004"),
            (6, 0) => Some("2007"),
            (6.., _) => Some("2010"),
        };
    }
    if ua.contains("windows 3.") || ua.contains("windows 3 ") || ua.contains("win16") || ua.contains("windows 95") || ua.contains("win95") {
        return Some("1996");
    }
    if ua.contains("windows 98") || ua.contains("win98") || ua.contains("windows 2000") || ua.contains("windows me") || ua.contains("win 9x 4.90") || ua.contains("win9x 4.90") {
        return Some("1999");
    }
    if ua.contains("windows xp") || ua.contains("winxp") {
        return Some("2004");
    }
    if ua.contains("windows vista") {
        return Some("2007");
    }
    if ["windows 7", "windows 8", "windows 10", "windows 11"].iter().any(|s| ua.contains(s)) {
        return Some("2010");
    }
    linux_archive_year(&ua)
}

/// Shared Linux/Android classification for Wayback and the native portal
/// layouts. The caller has already normalized the user agent to lowercase.
pub(crate) fn linux_archive_year(ua: &str) -> Option<&'static str> {
    if ua.contains("android") {
        Some("2010")
    } else if ua.contains("linux") {
        Some("2004")
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn known_windows_and_unknown_browsers() {
        for (ua, expected) in [
            ("Mozilla/2.0 (compatible; MSIE 3.0; Windows 3.11)", Some("1996")),
            ("Mozilla/4.0 (compatible; MSIE 5.0; Windows 3.1; Win16)", Some("1996")),
            ("Mozilla/4.0 (compatible; MSIE 5.5; Windows 95)", Some("1996")),
            ("Mozilla/4.0 (compatible; MSIE 5.0; Windows NT 4.0)", Some("1996")),
            ("Mozilla/4.0 (compatible; MSIE 5.5; Windows 98)", Some("1999")),
            ("Mozilla/4.0 (compatible; MSIE 5.5; Windows NT 5.0)", Some("1999")),
            ("Mozilla/4.0 (compatible; MSIE 5.5; Win 9x 4.90)", Some("1999")),
            ("Mozilla/4.0 (compatible; MSIE 6.0; Windows NT 5.1)", Some("2004")),
            ("Mozilla/5.0 (Windows NT 5.2; Win64; x64)", Some("2004")),
            ("Mozilla/4.0 (compatible; MSIE 6.0; Windows XP)", Some("2004")),
            ("Mozilla/4.0 (compatible; MSIE 6.0; WinXP)", Some("2004")),
            ("Mozilla/5.0 (Windows NT 6.0; WOW64)", Some("2007")),
            ("Mozilla/5.0 (Windows NT 6.1)", Some("2010")),
            ("Mozilla/5.0 (Windows NT 6.2)", Some("2010")),
            ("Mozilla/5.0 (Windows NT 10.0; Win64; x64)", Some("2010")),
            ("Mozilla/5.0 (Windows Vista)", Some("2007")),
            ("Mozilla/5.0 (Windows 7)", Some("2010")),
            ("Mozilla/5.0 (X11; Linux x86_64)", Some("2004")),
            ("Mozilla/5.0 (X11; Linux i686)", Some("2004")),
            ("Mozilla/5.0 (Linux; Android 13)", Some("2010")),
            ("Mozilla/4.0 (compatible; MSIE 5.0; Win32)", None),
            ("Mozilla/5.0 (Windows NT nonsense)", None),
        ] { assert_eq!(windows_archive_year(Some(ua)), expected, "{ua}"); }
        assert_eq!(windows_archive_year(None), None);
    }
}
