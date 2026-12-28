//! Authentic 1998 Webmail & Free E-Mail Account Signup Emulation
//!
//! Emulates late-1990s webmail portals backed by `MailStore` (shared with live SMTP/POP3/IMAP4):
//! - **MSN Hotmail** (`http://www.hotmail.com/`, `http://lc2.law5.hotmail.passport.com/cgi-bin/login`)
//! - **AOL NetMail** (`http://netmail.aol.com/`, `http://www.aol.com/netmail`)
//! - **Prodigy Internet Personal Mail** (`http://mail.prodigy.net/`, `http://www.prodigy.com/mail`)
//! - **MindSpring PostOffice** (`http://mail.mindspring.com/`, `http://www.mindspring.com/mail`)

use std::collections::BTreeMap;

#[path = "aol_mail.rs"]
mod aol_mail;
#[path = "aol_mail_2004.rs"]
mod aol_mail_2004;
#[path = "hotmail_explorer.rs"]
mod hotmail_explorer;
#[path = "hotmail_2003.rs"]
mod hotmail_2003;
#[path = "yahoo_mail.rs"]
mod yahoo_mail;
#[path = "yahoo_mail_2004.rs"]
mod yahoo_mail_2004;

use crate::http_wire::{html_escape, parse_query_params, HttpResponse, ParsedRequest};
use crate::mail_server::{MailAccount, MailMessage, MailProvider, MailStore};

#[derive(Debug, Clone)]
struct BrandTheme {
    provider: MailProvider,
    hotmail_2003: bool,
    hotmail_explorer: bool,
    hotmail_unread_only: bool,
    aol_old_mail: bool,
    aol_2004: bool,
    /// Yahoo! Mail 2004: the tabbed "Mail Beta" chrome instead of the 1999 frame.
    yahoo_2004: bool,
    yahoo_old_mail: bool,
    base_url: &'static str,
    portal_url: &'static str,
    cookie_name: &'static str,
    banner_bg: &'static str,
    sidebar_bg: &'static str,
    accent_bg: &'static str,
    accent_fg: &'static str,
    logo_asset: &'static str,
    tagline: &'static str,
}

impl BrandTheme {
    fn for_provider(p: MailProvider) -> Self {
        match p {
            MailProvider::Hotmail => Self {
                yahoo_2004: false,
                yahoo_old_mail: false,
                provider: MailProvider::Hotmail,
                hotmail_2003: false,
                hotmail_explorer: false,
                hotmail_unread_only: false,
                aol_old_mail: false,
                aol_2004: false,
                base_url: "http://www.hotmail.com",
                portal_url: "http://www.msn.com/",
                cookie_name: "rw_hm_sid",
                banner_bg: "#003366",
                sidebar_bg: "#336699",
                accent_bg: "#FFCC00",
                accent_fg: "#003366",
                logo_asset: "/__retroweb__/asset/hotmail_logo.gif",
                tagline: "The World's FREE Web-Based E-Mail",
            },
            MailProvider::Aol => Self {
                yahoo_2004: false,
                yahoo_old_mail: false,
                provider: MailProvider::Aol,
                hotmail_2003: false,
                hotmail_explorer: false,
                hotmail_unread_only: false,
                aol_old_mail: false,
                aol_2004: false,
                base_url: "http://www.aol.com/netmail",
                portal_url: "http://www.aol.com/",
                cookie_name: "rw_aol_sid",
                banner_bg: "#003399",
                sidebar_bg: "#EBF2FA",
                accent_bg: "#FFCC00",
                accent_fg: "#003399",
                logo_asset: "/__retroweb__/asset/aol_logo.gif",
                tagline: "AOL NetMail -- Read Your AOL Mail Anywhere on the Web!",
            },
            MailProvider::Prodigy => Self {
                yahoo_2004: false,
                yahoo_old_mail: false,
                provider: MailProvider::Prodigy,
                hotmail_2003: false,
                hotmail_explorer: false,
                hotmail_unread_only: false,
                aol_old_mail: false,
                aol_2004: false,
                base_url: "http://www.prodigy.com/mail",
                portal_url: "http://www.prodigy.com/",
                cookie_name: "rw_prodigy_sid",
                banner_bg: "#003366",
                sidebar_bg: "#FFFFCC",
                accent_bg: "#CC0000",
                accent_fg: "#FFFFFF",
                logo_asset: "/__retroweb__/asset/prodigy_logo.gif",
                tagline: "Prodigy Internet Personal Mail & Messaging",
            },
            MailProvider::MindSpring => Self {
                yahoo_2004: false,
                yahoo_old_mail: false,
                provider: MailProvider::MindSpring,
                hotmail_2003: false,
                hotmail_explorer: false,
                hotmail_unread_only: false,
                aol_old_mail: false,
                aol_2004: false,
                base_url: "http://www.mindspring.com/mail",
                portal_url: "http://www.mindspring.com/",
                cookie_name: "rw_ms_sid",
                banner_bg: "#000066",
                sidebar_bg: "#FFCC00",
                accent_bg: "#CC0000",
                accent_fg: "#FFFFFF",
                logo_asset: "/__retroweb__/asset/mindspring_logo.gif",
                tagline: "MindSpring PostOffice WebMail",
            },
            MailProvider::Yahoo => Self {
                provider: MailProvider::Yahoo,
                yahoo_2004: false,
                yahoo_old_mail: false,
                hotmail_2003: false,
                hotmail_explorer: false,
                hotmail_unread_only: false,
                aol_old_mail: false,
                aol_2004: false,
                base_url: "http://mail.yahoo.com",
                portal_url: "http://www.yahoo.com/",
                cookie_name: "rw_yahoo_sid",
                banner_bg: "#7A75C9",
                sidebar_bg: "#E1E6F5",
                accent_bg: "#FF9900",
                accent_fg: "#FFFFFF",
                logo_asset: "/__retroweb__/asset/99_logo.gif",
                tagline: "Yahoo! Mail - The best web-based email!",
            },
        }
    }
}

/// Inspect `(host, path_and_query)` to determine if this request belongs to one of the
/// emulated webmail / signup portals, returning `(MailProvider, sub_route_and_query)`.
pub fn match_webmail_route(host: &str, path_and_query: &str) -> Option<(MailProvider, String)> {
    let h = host
        .trim()
        .trim_end_matches('.')
        .split(':')
        .next()
        .unwrap_or(host)
        .to_ascii_lowercase();

    // 1. Dedicated Hotmail & MSN Passport Login Hosts
    if h == "hotmail.com"
        || h == "www.hotmail.com"
        || h.ends_with(".hotmail.com")
        || h.ends_with(".hotmail.passport.com")
    {
        return Some((MailProvider::Hotmail, path_and_query.to_string()));
    }

    // 2. AOL NetMail Subdomains OR `/netmail*` / `/mail*` on `aol.com`
    if h == "netmail.aol.com" || h == "webmail.aol.com" || h == "mail.aol.com" {
        return Some((MailProvider::Aol, path_and_query.to_string()));
    }
    if h == "aol.com" || h == "www.aol.com" {
        if let Some(sub) = strip_prefix_route(path_and_query, "/netmail")
            .or_else(|| strip_prefix_route(path_and_query, "/mail"))
        {
            return Some((MailProvider::Aol, sub));
        }
    }

    // 3. Prodigy Mail Subdomains OR `/mail*` on `prodigy.com` / `prodigy.net`
    if h == "mail.prodigy.net" || h == "mail.prodigy.com" || h == "webmail.prodigy.net" {
        return Some((MailProvider::Prodigy, path_and_query.to_string()));
    }
    if h == "prodigy.com" || h == "www.prodigy.com" || h == "prodigy.net" || h == "www.prodigy.net"
    {
        if let Some(sub) = strip_prefix_route(path_and_query, "/mail") {
            return Some((MailProvider::Prodigy, sub));
        }
    }

    // 4. MindSpring PostOffice Subdomains OR `/mail*` on `mindspring.com` / `mindspring.net`
    if h == "mail.mindspring.com" || h == "webmail.mindspring.com" || h == "pop.mindspring.com" {
        return Some((MailProvider::MindSpring, path_and_query.to_string()));
    }
    if h == "mindspring.com"
        || h == "www.mindspring.com"
        || h == "mindspring.net"
        || h == "www.mindspring.net"
    {
        if let Some(sub) = strip_prefix_route(path_and_query, "/mail") {
            return Some((MailProvider::MindSpring, sub));
        }
    }

    // 5. Yahoo! Mail. `mail.yahoo.com` answered with the archived
    //    `login.yahoo.com/config/mail` page until you signed in, so both hosts
    //    (and the subdomains that page links to) share one mailbox handler.
    //    `www.yahoo.com` is deliberately *not* matched here: its `/Mail/` page is
    //    a portal page and belongs to `yahoo_home`.
    if h == "mail.yahoo.com"
        || h == "login.yahoo.com"
        || h == "compose.mail.yahoo.com"
        || h == "edit.yahoo.com"
        || h == "billing.mail.yahoo.com"
        || h.ends_with(".mail.yahoo.com")
    {
        return Some((MailProvider::Yahoo, path_and_query.to_string()));
    }

    None
}

fn strip_prefix_route(path_and_query: &str, prefix: &str) -> Option<String> {
    let (p, q) = match path_and_query.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (path_and_query, None),
    };
    if p.eq_ignore_ascii_case(prefix) {
        return Some(match q {
            Some(qs) => format!("/?{qs}"),
            None => "/".to_string(),
        });
    }
    let with_slash = format!("{prefix}/");
    if p.len() >= with_slash.len() && p[..with_slash.len()].eq_ignore_ascii_case(&with_slash) {
        let rest = &p[prefix.len()..];
        return Some(match q {
            Some(qs) => format!("{rest}?{qs}"),
            None => rest.to_string(),
        });
    }
    None
}

/// Use the Explorer-inspired HTML/CSS only for recognizably capable browsers.
/// IE 2/3, Netscape 4 and unknown agents keep the original simple 1999 markup.
fn supports_explorer_mail(user_agent: &str) -> bool {
    let ua = user_agent.to_ascii_lowercase();
    if let Some(pos) = ua.find("msie ") {
        return ua[pos + 5..].split(|c: char| !c.is_ascii_digit()).next()
            .and_then(|v| v.parse::<u16>().ok()).map(|v| v >= 4).unwrap_or(false);
    }
    ua.starts_with("mozilla/5.")
}

/// Handle a Webmail HTTP request (GET or POST) for Hotmail, AOL, Prodigy, or MindSpring.
/// If `studio_prefix_override` is provided (e.g. `/__retroweb__/webmail/hotmail`), links stay
/// inside Studio preview even without configuring the browser proxy!
pub async fn handle_webmail_http(
    provider: MailProvider, sub_path_and_query: &str, req: &ParsedRequest, store: &MailStore, studio_prefix_override: Option<&str>,
) -> HttpResponse {
    let r = handle_webmail_http_inner(provider, sub_path_and_query, req, store, studio_prefix_override).await;
    if provider == MailProvider::Hotmail || provider == MailProvider::Aol || provider == MailProvider::Yahoo { r.with_header("Vary", "User-Agent").with_header("Cache-Control", "no-store") } else { r }
}

async fn handle_webmail_http_inner(
    provider: MailProvider,
    sub_path_and_query: &str,
    req: &ParsedRequest,
    store: &MailStore,
    studio_prefix_override: Option<&str>,
) -> HttpResponse {
    let mut theme = BrandTheme::for_provider(provider);
    theme.hotmail_2003 = provider == MailProvider::Hotmail
        && crate::startpages::uses_newer_startpage(req.header("user-agent").unwrap_or(""));
    theme.hotmail_explorer = provider == MailProvider::Hotmail && !theme.hotmail_2003
        && supports_explorer_mail(req.header("user-agent").unwrap_or(""));
    let base_href = studio_prefix_override.unwrap_or(theme.base_url);

    let (path, query_str) = match sub_path_and_query.split_once('?') {
        Some((p, q)) => (p, q),
        None => (sub_path_and_query, ""),
    };
    let mut params = parse_query_params(query_str);
    if req.method.eq_ignore_ascii_case("POST") && !req.body.is_empty() {
        let form_str = String::from_utf8_lossy(&req.body);
        for (k, v) in parse_query_params(&form_str) {
            params.insert(k, v);
        }
    }

    theme.aol_2004 = provider == MailProvider::Aol && crate::startpages::uses_newer_startpage(req.header("user-agent").unwrap_or(""));
    theme.aol_old_mail = provider == MailProvider::Aol && params.get("show").is_some_and(|s| s.eq_ignore_ascii_case("old"));
    theme.hotmail_unread_only = theme.hotmail_2003 && params.get("show").map(|s| s == "unread").unwrap_or(false);
    // Yahoo: era from the client, exactly like the portal; "Old Mail" from ?show=.
    theme.yahoo_2004 = provider == MailProvider::Yahoo
        && crate::startpages::uses_newer_startpage(req.header("user-agent").unwrap_or(""));
    theme.yahoo_old_mail = provider == MailProvider::Yahoo
        && params.get("show").is_some_and(|s| s.eq_ignore_ascii_case("old"));

    let sid_opt = params
        .get("sid")
        .cloned()
        .filter(|s| !s.is_empty())
        .or_else(|| req.cookie(theme.cookie_name));

    let current_acc = match sid_opt.as_deref() {
        Some(tok) => store.get_account_by_session(tok).await,
        None => None,
    };

    let clean_path = path.trim_end_matches('/');
    let action = params
        .get("action")
        .map(|s| s.as_str())
        .unwrap_or(match clean_path {
            "/signup" | "/register" | "/cgi-bin/register" => "signup",
            "/login" | "/cgi-bin/login" => "login",
            "/logout" => "logout",
            "/compose" => "compose",
            "/send" => "send",
            "/read" => "read",
            "/delete" => "delete",
            "/delete-selected" => "delete-selected",
            "/setup" | "/client-setup" => "setup",
            "/inbox" | "/cgi-bin/HoTMaiL" => "inbox",
            _ => "",
        });

    // ── Logout ───────────────────────────────────────────────────────────────
    if action == "logout" {
        if let Some(ref tok) = sid_opt {
            store.destroy_web_session(tok).await;
        }
        return render_landing_or_login(
            &theme,
            base_href,
            Some("You have signed out safely."),
            None,
        )
        .with_header(
            "Set-Cookie",
            format!("{}=; Path=/; Max-Age=0", theme.cookie_name),
        );
    }

    // ── Account Registration (GET form / POST create) ────────────────────────
    if action == "signup" {
        if req.method.eq_ignore_ascii_case("POST") && params.contains_key("username") {
            let username = params.get("username").map(|s| s.as_str()).unwrap_or("");
            let password = params.get("password").map(|s| s.as_str()).unwrap_or("");
            let confirm = params
                .get("password2")
                .map(|s| s.as_str())
                .unwrap_or(password);
            let full_name = params.get("full_name").map(|s| s.as_str()).unwrap_or("");

            if password != confirm {
                return render_signup_page(
                    &theme,
                    base_href,
                    Some("Passwords did not match. Please re-type your password."),
                    username,
                    full_name,
                );
            }

            match store
                .register_account(username, provider, password, full_name)
                .await
            {
                Ok(acc) => {
                    let tok = store.create_web_session(&acc.email).await;
                    let resp = render_mailbox_ui(
                        &theme,
                        base_href,
                        &acc,
                        &tok,
                        "INBOX",
                        store,
                        Some(&format!(
                            "Congratulations! Your new address {} is active!",
                            acc.email
                        )),
                    )
                    .await;
                    return resp
                        .with_header("Set-Cookie", format!("{}={tok}; Path=/", theme.cookie_name));
                }
                Err(e) => {
                    return render_signup_page(
                        &theme,
                        base_href,
                        Some(&e.to_string()),
                        username,
                        full_name,
                    );
                }
            }
        }
        return render_signup_page(&theme, base_href, None, "", "");
    }

    // ── Login Submission ─────────────────────────────────────────────────────
    if action == "login" && req.method.eq_ignore_ascii_case("POST") {
        let login = params
            .get("login")
            .or_else(|| params.get("username"))
            .map(|s| s.as_str())
            .unwrap_or("");
        let passwd = params
            .get("passwd")
            .or_else(|| params.get("password"))
            .map(|s| s.as_str())
            .unwrap_or("");

        if let Some(acc) = store.authenticate(login, passwd, Some(provider)).await {
            let tok = store.create_web_session(&acc.email).await;
            // A GET of the real inbox after a successful POST also avoids rendering it
            // under /login, which some older browsers handle differently for images.
            // Carry the existing session token for clients that do not accept cookies.
            let resp = if provider == MailProvider::Hotmail {
                HttpResponse::redirect(format!("{base_href}/inbox?sid={tok}"), "webmail-login")
            } else {
                render_mailbox_ui(&theme, base_href, &acc, &tok, "INBOX", store, None).await
            };
            return resp.with_header("Set-Cookie", format!("{}={tok}; Path=/", theme.cookie_name));
        } else {
            return render_landing_or_login(
                &theme,
                base_href,
                None,
                Some("Invalid Sign-In Name / Screen Name or Password. Need an account? Sign up FREE!"),
            );
        }
    }

    // ── Authenticated Mailbox Views ──────────────────────────────────────────
    if let (Some(acc), Some(tok)) = (current_acc, sid_opt) {
        match action {
            "compose" => {
                let to_prefill = params.get("to").map(|s| s.as_str()).unwrap_or("");
                let subj_prefill = params.get("subject").map(|s| s.as_str()).unwrap_or("");
                let body_prefill = params.get("quote").map(|s| s.as_str()).unwrap_or("");
                return render_compose_ui(
                    &theme,
                    base_href,
                    &acc,
                    &tok,
                    to_prefill,
                    subj_prefill,
                    body_prefill,
                    None,
                );
            }
            "send" if req.method.eq_ignore_ascii_case("POST") => {
                let to_raw = params.get("to").cloned().unwrap_or_default();
                let subject = params.get("subject").cloned().unwrap_or_default();
                let body = params.get("body").cloned().unwrap_or_default();
                let rcpts: Vec<String> = to_raw
                    .split([',', ';'])
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();

                if rcpts.is_empty() {
                    return render_compose_ui(
                        &theme,
                        base_href,
                        &acc,
                        &tok,
                        &to_raw,
                        &subject,
                        &body,
                        Some("Please enter at least one recipient e-mail address."),
                    );
                }

                let from_hdr = format!("{} <{}>", acc.full_name, acc.email);
                match store
                    .deliver_message(&from_hdr, &rcpts, &subject, &body, None, true)
                    .await
                {
                    Ok(cnt) => {
                        let note = if cnt > 0 {
                            format!("Message sent! Delivered to {cnt} local mailbox(es) and saved in Sent.")
                        } else {
                            "Message saved to Sent folder (recipient is external or not yet registered locally).".to_string()
                        };
                        return render_mailbox_ui(
                            &theme,
                            base_href,
                            &acc,
                            &tok,
                            "INBOX",
                            store,
                            Some(&note),
                        )
                        .await;
                    }
                    Err(e) => {
                        return render_compose_ui(
                            &theme,
                            base_href,
                            &acc,
                            &tok,
                            &to_raw,
                            &subject,
                            &body,
                            Some(&format!("Delivery failed: {e}")),
                        );
                    }
                }
            }
            "read" => {
                let uid: u64 = params.get("uid").and_then(|s| s.parse().ok()).unwrap_or(0);
                if let Some(msg) = store.get_message_and_mark_seen(&acc.email, uid).await {
                    return render_read_message_ui(&theme, base_href, &acc, &tok, &msg);
                }
                return render_mailbox_ui(
                    &theme,
                    base_href,
                    &acc,
                    &tok,
                    "INBOX",
                    store,
                    Some("Message not found."),
                )
                .await;
            }
            "delete-selected" if req.method.eq_ignore_ascii_case("POST") => {
                let folder = params.get("folder").map(|s| s.as_str()).unwrap_or("INBOX");
                let op = params.get("op").map(|s| s.as_str()).unwrap_or("Delete");
                let target = params.get("target").map(|s| s.as_str()).unwrap_or("");
                let valid_target = ["INBOX", "Sent", "Drafts", "Junk", "Trash"]
                    .iter().any(|v| v.eq_ignore_ascii_case(target));
                let valid_op = op == "Delete" || (theme.provider == MailProvider::Hotmail
                    && (op == "Mark as Unread" || op == "Junk" || (op == "Move" && valid_target)));
                let ids: Vec<u64> = params.keys().filter_map(|k| k.strip_prefix("select_").and_then(|s| s.parse().ok())).collect();
                let note = if !valid_op {
                    "Invalid message action or folder.".to_string()
                } else {
                    match store.apply_webmail_selection(&acc.email, folder, &ids, op, target).await {
                        Ok(0) => "No messages selected, or no changes were needed.".to_string(),
                        Ok(count) if op == "Mark as Unread" => format!("{count} message(s) marked unread."),
                        Ok(count) if op == "Junk" => format!("{count} message(s) moved to Junk E-mail."),
                        Ok(count) if op == "Move" => format!("{count} message(s) moved to {target}."),
                        Ok(count) if folder.eq_ignore_ascii_case("Trash") => format!("{count} message(s) permanently deleted."),
                        Ok(count) => format!("{count} message(s) moved to Trash."),
                        Err(_) => "Unable to update the selected messages.".to_string(),
                    }
                };
                return render_mailbox_ui(&theme, base_href, &acc, &tok, folder, store, Some(&note)).await;
            }
            "delete" => {
                let uid: u64 = params.get("uid").and_then(|s| s.parse().ok()).unwrap_or(0);
                let folder = params.get("folder").map(|s| s.as_str()).unwrap_or("INBOX");
                let _ = store.move_or_delete_message(&acc.email, uid, "Trash").await;
                return render_mailbox_ui(
                    &theme,
                    base_href,
                    &acc,
                    &tok,
                    folder,
                    store,
                    Some("Message moved to Trash."),
                )
                .await;
            }
            "setup" => {
                return render_client_setup_ui(&theme, base_href, &acc, &tok, store).await;
            }
            _ => {
                let folder = params.get("folder").map(|s| s.as_str()).unwrap_or("INBOX");
                return render_mailbox_ui(&theme, base_href, &acc, &tok, folder, store, None).await;
            }
        }
    }

    render_landing_or_login(&theme, base_href, None, None)
}

// ── Authentic 1998 Landing / Sign-In Pages ───────────────────────────────────

fn render_landing_or_login(
    theme: &BrandTheme,
    base_href: &str,
    info_flash: Option<&str>,
    err_flash: Option<&str>,
) -> HttpResponse {
    let flash_html = build_flash_banner(info_flash, err_flash);

    // Yahoo! Mail's sign-in page is the real archived capture, retargeted.
    if theme.provider == MailProvider::Yahoo {
        return crate::startpages::yahoo_home::mail_login(base_href, &flash_html, theme.yahoo_2004)
            .with_header("Cache-Control", "no-store");
    }

    let html = match theme.provider {
        MailProvider::Hotmail => format!(
            "<!DOCTYPE HTML PUBLIC \"-//W3C//DTD HTML 3.2 Final//EN\">\r\n\
<html><head><title>Welcome to MSN Hotmail</title><style type=\"text/css\">html,body {{height:100%;margin:0;padding:0}}</style></head>\r\n\
<body bgcolor=\"#FFFFFF\" text=\"#000000\" link=\"#003366\" vlink=\"#666666\" topmargin=\"0\" leftmargin=\"0\" marginwidth=\"0\" marginheight=\"0\">\r\n\
<table class=\"hotlogin-page\" width=\"100%\" height=\"100%\" border=\"0\" cellpadding=\"0\" cellspacing=\"0\">\r\n\
<tr valign=\"top\">\r\n\
  <!-- Authentic 1998 Hotmail Left Navy-Slate Sidebar with bkgdhome2.gif -->\r\n\
  <td width=\"185\" bgcolor=\"#336699\" background=\"/__retroweb__/asset/hotmail_bg.gif\" align=\"center\">\r\n\
    <table class=\"hotlogin-sidebar\" width=\"100%\" height=\"100%\" border=\"0\" cellpadding=\"0\" cellspacing=\"0\"><tr height=\"1%\"><td align=\"center\" valign=\"top\">\r\n\
    <br><img src=\"/__retroweb__/asset/hotmail_logo.gif\" width=\"236\" height=\"60\" border=\"0\" alt=\"MSN Hotmail\"><br><br>\r\n\
    <table width=\"165\" border=\"0\" cellpadding=\"6\" cellspacing=\"0\" bgcolor=\"#003366\">\r\n\
      <tr><td><font face=\"Verdana,Arial,Helvetica\" size=\"2\" color=\"#FFCC00\"><b>New to Hotmail?</b></font><br>\r\n\
      <font face=\"Verdana,Arial,Helvetica\" size=\"1\" color=\"#FFFFFF\">Get your own FREE, private <b>@hotmail.com</b> e-mail address in 30 seconds!</font><br><br>\r\n\
      <center><a href=\"{base_href}/signup\"><font face=\"Verdana,Arial\" size=\"2\" color=\"#FFFF66\"><b>&gt;&gt; Sign Up Now! &lt;&lt;</b></font></a></center>\r\n\
      </td></tr>\r\n\
    </table><br>\r\n\
    </td></tr><tr><td class=\"hotlogin-bottom\" valign=\"bottom\" align=\"center\">\r\n\
    <img src=\"/__retroweb__/asset/hotmail_passport.gif\" width=\"80\" height=\"25\" border=\"0\" alt=\"MSN Passport\"><br><br>\r\n\
    <font face=\"Verdana,Arial\" size=\"1\" color=\"#FFFFFF\">Works with Web browsers<br><b>AND</b> Outlook Express,<br>Eudora &amp; Netscape Mail!<br><br>\r\n\
    <a href=\"http://www.msn.com/\"><font color=\"#FFCC00\">Back to MSN.com</font></a></font><br><br>\r\n\
    </td></tr></table>\r\n\
  </td>\r\n\
  <!-- Main Sign-In Area -->\r\n\
  <td bgcolor=\"#FFFFFF\" style=\"padding:16px;\"><table width=\"96%\" border=\"0\" cellpadding=\"10\" cellspacing=\"0\"><tr><td>\r\n\
    <font face=\"Verdana,Arial,Helvetica\" size=\"4\" color=\"#003366\"><b>The World's FREE Web-Based E-Mail</b></font><br>\r\n\
    <font face=\"Verdana,Arial,Helvetica\" size=\"2\" color=\"#336699\">Over 30 million members worldwide &middot; Webmail + POP3 + IMAP4 + SMTP enabled!</font>\r\n\
    <hr size=\"1\" noshade color=\"#336699\">\r\n\
    {flash_html}\r\n\
    <form method=\"POST\" action=\"{base_href}/login\">\r\n\
    <input type=\"hidden\" name=\"action\" value=\"login\">\r\n\
    <table width=\"440\" border=\"1\" cellpadding=\"10\" cellspacing=\"0\" bordercolor=\"#336699\" bgcolor=\"#F2F6FA\"><tr><td>\r\n\
      <font face=\"Verdana,Arial\" size=\"2\" color=\"#003366\"><b>Hotmail Member Sign-In</b></font><br><br>\r\n\
      <table border=\"0\" cellpadding=\"4\" cellspacing=\"0\">\r\n\
        <tr><td align=\"right\"><font face=\"Verdana,Arial\" size=\"2\"><b>Sign-In Name:</b></font></td>\r\n\
            <td><input type=\"text\" name=\"login\" size=\"20\"> <font face=\"Verdana,Arial\" size=\"2\"><b>@hotmail.com</b></font></td></tr>\r\n\
        <tr><td align=\"right\"><font face=\"Verdana,Arial\" size=\"2\"><b>Password:</b></font></td>\r\n\
            <td><input type=\"password\" name=\"passwd\" size=\"20\"> <input type=\"submit\" value=\"Sign In\"></td></tr>\r\n\
      </table>\r\n\
    </td></tr></table>\r\n\
    </form>\r\n\
    <table width=\"440\" border=\"0\" cellpadding=\"8\" cellspacing=\"0\" bgcolor=\"#FFF8DC\">\r\n\
      <tr><td><font face=\"Verdana,Arial\" size=\"2\"><b>Don't have a @hotmail.com address yet?</b><br>\r\n\
      Click <a href=\"{base_href}/signup\"><b>Sign Up for FREE MSN Hotmail</b></a> to create your mailbox immediately — then read &amp; send e-mail here on the Web OR connect Outlook Express / Eudora / Netscape Messenger via POP3, IMAP4 &amp; SMTP!</font></td></tr>\r\n\
    </table>\r\n\
  </td></tr></table></td>\r\n\
</tr></table></body></html>\r\n"
        ),
        MailProvider::Aol if theme.aol_2004 => {
            let home = if base_href.starts_with('/') { "/_proxy/http://www.aol.com/" } else { "http://www.aol.com/" };
            format!(r##"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 4.01 Transitional//EN"><html><head><title>AOL Mail on the Web</title></head><body bgcolor="#FFFFFF" link="#005599"><center><table width="732" cellpadding="5" cellspacing="0" border="0"><tr bgcolor="#e5f2fa"><td><a href="{home}"><img src="/__retroweb__/asset/aol04_logo.gif" width="182" height="35" border="0" alt="AOL.COM"></a></td><td align="right"><font face="Arial" size="2"><a href="{home}">AOL.COM Home</a></font></td></tr><tr><td colspan="2" bgcolor="#729dc1"><font face="Arial" size="3" color="#FFFFFF"><b>AOL Mail on the Web</b></font></td></tr><tr valign="top"><td width="450"><br><font face="Arial" size="3" color="#004477"><b>Welcome to AOL Mail on the Web</b></font><p><font face="Arial" size="2">Read and send your AOL e-mail from any computer with a Web browser.</font></p>{flash_html}</td><td bgcolor="#eaf4fa"><font face="Arial" size="2"><b>AOL Members, Sign On</b></font><form method="POST" action="{base_href}/login"><input type="hidden" name="action" value="login"><font face="Arial" size="2">Screen Name:<br><input name="login" size="18"><br>Password:<br><input type="password" name="passwd" size="18"><br><input type="submit" value="Sign On"></font></form><font face="Arial" size="2"><a href="{base_href}/signup">Get a Screen Name</a></font></td></tr></table></center></body></html>"##)
        },
        MailProvider::Aol => {
            let home = if base_href.starts_with('/') { "/_proxy/http://www.aol.com/" } else { "http://www.aol.com/" };
            format!(r##"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 3.2 Final//EN">
<html><head><title>AOL Mail on the Web</title></head><body bgcolor="#FFFFFF" text="#000000" link="#0000CC" vlink="#660066"><center>
<table width="585" border="0" cellpadding="0" cellspacing="0"><tr><td><a href="{home}"><img src="/__retroweb__/asset/aol99_logo.gif" width="119" height="26" border="0" alt="AOL.COM"></a></td><td bgcolor="#CC0000"><font face="Arial" size="2" color="#FFFFFF"><b>&nbsp; AOL Mail on the Web</b></font></td></tr></table><br>
<table width="585" border="0" cellpadding="6" cellspacing="0"><tr><td colspan="2"><img src="/__retroweb__/asset/aol99_mailbox.gif" width="300" height="38" border="0" alt="AOL Mail on the Web"><hr size="1">{flash_html}</td></tr><tr valign="top"><td width="330"><font face="Arial,Helvetica" size="2"><b>What is AOL Mail on the Web?</b><br>AOL Mail on the Web lets you send and receive your AOL e-mail from any computer with a Web browser. Type in your AOL screen name and password to read, save, respond to, and forward AOL e-mail.</font><br><br><font face="Arial,Helvetica" size="2"><a href="{base_href}/signup"><b>Get an AOL Screen Name</b></a></font></td><td width="250" bgcolor="#E5F1F8"><form method="POST" action="{base_href}/login"><input type="hidden" name="action" value="login"><font face="Arial" size="2"><b>Screen Name:</b><br><input type="text" name="login" size="18"><br><b>Password:</b><br><input type="password" name="passwd" size="18"><br><input type="submit" value="Sign On"></font></form></td></tr></table><hr width="585" size="1"><font face="Arial" size="1"><a href="{home}">AOL.COM Home</a> | <a href="{base_href}/signup">Get a Screen Name</a></font></center></body></html>"##)
        },
        _ => {
            let domain = theme.provider.primary_domain();
            let brand = theme.provider.display_name();
            format!(
                "<!DOCTYPE HTML PUBLIC \"-//W3C//DTD HTML 3.2 Final//EN\">\r\n\
<html><head><title>{brand} -- Member Sign-In</title></head>\r\n\
<body bgcolor=\"#FFFFFF\" text=\"#000000\" link=\"#003366\" vlink=\"#660066\">\r\n\
<center>\r\n\
<table width=\"610\" border=\"0\" cellpadding=\"8\" cellspacing=\"0\" bgcolor=\"{}\">\r\n\
  <tr><td><a href=\"{}\"><img src=\"{}\" border=\"0\" alt=\"{brand}\"></a></td>\r\n\
      <td align=\"right\"><font face=\"Arial,Helvetica\" size=\"3\" color=\"#FFCC00\"><b>{brand}</b></font><br>\r\n\
      <a href=\"{}\"><font face=\"Arial\" size=\"1\" color=\"#FFFFFF\">Return to Portal Home</font></a></td></tr>\r\n\
</table>\r\n\
<table width=\"610\" border=\"1\" cellpadding=\"14\" cellspacing=\"0\" bordercolor=\"#003366\">\r\n\
  <tr valign=\"top\">\r\n\
    <td width=\"360\">\r\n\
      {flash_html}\r\n\
      <font face=\"Arial,Helvetica\" size=\"4\" color=\"#003366\"><b>Member Mailbox Sign-In</b></font><br><br>\r\n\
      <form method=\"POST\" action=\"{base_href}/login\">\r\n\
      <input type=\"hidden\" name=\"action\" value=\"login\">\r\n\
      <table border=\"0\" cellpadding=\"5\" cellspacing=\"0\" bgcolor=\"#F4F6FA\">\r\n\
        <tr><td align=\"right\"><font face=\"Arial\" size=\"2\"><b>Member ID:</b></font></td>\r\n\
            <td><input type=\"text\" name=\"login\" size=\"16\"> <font face=\"Arial\" size=\"2\"><b>@{domain}</b></font></td></tr>\r\n\
        <tr><td align=\"right\"><font face=\"Arial\" size=\"2\"><b>Password:</b></font></td>\r\n\
            <td><input type=\"password\" name=\"passwd\" size=\"16\"></td></tr>\r\n\
        <tr><td></td><td><input type=\"submit\" value=\"Open Mailbox\"></td></tr>\r\n\
      </table>\r\n\
      </form>\r\n\
    </td>\r\n\
    <td width=\"250\" bgcolor=\"{}\">\r\n\
      <font face=\"Arial,Helvetica\" size=\"3\" color=\"#003366\"><b>New Member Enrollment</b></font><br><br>\r\n\
      <font face=\"Arial,Helvetica\" size=\"2\">Claim your personal <b>@{domain}</b> e-mail box for Webmail, POP3, IMAP4, and SMTP!</font><br><br>\r\n\
      <a href=\"{base_href}/signup\"><font face=\"Arial\" size=\"3\" color=\"#CC0000\"><b>&gt;&gt; Register @{domain} Account</b></font></a>\r\n\
    </td>\r\n\
  </tr>\r\n\
</table></center></body></html>\r\n",
                theme.banner_bg,
                theme.portal_url,
                theme.logo_asset,
                theme.portal_url,
                theme.sidebar_bg,
            )
        }
    };

    HttpResponse::ok("text/html; charset=utf-8", html, "emulated-webmail")
}

fn render_signup_page(
    theme: &BrandTheme,
    base_href: &str,
    err_msg: Option<&str>,
    prefill_user: &str,
    prefill_name: &str,
) -> HttpResponse {
    let domain = theme.provider.primary_domain();
    let brand = theme.provider.display_name();
    let flash = build_flash_banner(None, err_msg);

    let html = format!(
        "<!DOCTYPE HTML PUBLIC \"-//W3C//DTD HTML 3.2 Final//EN\">\r\n\
<html><head><title>{brand} -- Free Account Registration</title></head>\r\n\
<body bgcolor=\"#FFFFFF\" text=\"#000000\" link=\"#003366\">\r\n\
<center>\r\n\
<table width=\"600\" border=\"0\" cellpadding=\"8\" cellspacing=\"0\" bgcolor=\"{}\">\r\n\
  <tr><td><img src=\"{}\" border=\"0\" alt=\"{brand}\"></td>\r\n\
      <td align=\"right\"><font face=\"Verdana,Arial\" size=\"3\" color=\"#FFCC00\"><b>New E-Mail Registration</b></font></td></tr>\r\n\
</table>\r\n\
<table width=\"600\" border=\"1\" cellpadding=\"14\" cellspacing=\"0\" bordercolor=\"#336699\">\r\n\
  <tr><td>\r\n\
    {flash}\r\n\
    <font face=\"Verdana,Arial\" size=\"3\" color=\"#003366\"><b>Create Your Official @{domain} Address</b></font><br>\r\n\
    <font face=\"Verdana,Arial\" size=\"2\">Your account works immediately on this Webmail site <b>and</b> over standard <b>SMTP, POP3, and IMAP4</b> in Outlook Express, Eudora, Netscape Communicator, or Claris Emailer.</font><br><br>\r\n\
    <form method=\"POST\" action=\"{base_href}/signup\">\r\n\
    <input type=\"hidden\" name=\"action\" value=\"signup\">\r\n\
    <table width=\"100%\" border=\"0\" cellpadding=\"6\" cellspacing=\"0\" bgcolor=\"#F4F7FB\">\r\n\
      <tr><td align=\"right\" width=\"190\"><font face=\"Verdana,Arial\" size=\"2\"><b>Your Display Name:</b></font></td>\r\n\
          <td><input type=\"text\" name=\"full_name\" size=\"28\" value=\"{}\"> <font size=\"1\">(e.g. Jane Doe)</font></td></tr>\r\n\
      <tr><td align=\"right\"><font face=\"Verdana,Arial\" size=\"2\"><b>Desired Handle:</b></font></td>\r\n\
          <td><input type=\"text\" name=\"username\" size=\"18\" value=\"{}\"> <font face=\"Verdana,Arial\" size=\"2\"><b>@{domain}</b></font></td></tr>\r\n\
      <tr><td align=\"right\"><font face=\"Verdana,Arial\" size=\"2\"><b>Password:</b></font></td>\r\n\
          <td><input type=\"password\" name=\"password\" size=\"18\"> <font size=\"1\">(min 3 chars)</font></td></tr>\r\n\
      <tr><td align=\"right\"><font face=\"Verdana,Arial\" size=\"2\"><b>Re-enter Password:</b></font></td>\r\n\
          <td><input type=\"password\" name=\"password2\" size=\"18\"></td></tr>\r\n\
      <tr><td></td><td><input type=\"submit\" value=\"Register My @{domain} Account Now!\"> &nbsp; <a href=\"{base_href}/login\"><font face=\"Arial\" size=\"2\">Cancel / Sign In</font></a></td></tr>\r\n\
    </table>\r\n\
    </form>\r\n\
  </td></tr>\r\n\
</table></center></body></html>\r\n",
        theme.banner_bg,
        theme.logo_asset,
        html_escape(prefill_name),
        html_escape(prefill_user),
    );

    HttpResponse::ok("text/html; charset=utf-8", html, "emulated-webmail")
}

// ── Authenticated Mailbox Chrome (Inbox / Sent / Trash / Read / Compose) ────

async fn render_mailbox_ui(
    theme: &BrandTheme,
    base_href: &str,
    acc: &MailAccount,
    sid: &str,
    folder: &str,
    store: &MailStore,
    flash_info: Option<&str>,
) -> HttpResponse {
    let mut msgs = store.list_folder_messages(&acc.email, folder).await;
    msgs.reverse(); // newest first
    let unread_cnt = msgs.iter().filter(|m| !m.seen).count();
    if theme.provider == MailProvider::Yahoo {
        let view = if theme.yahoo_old_mail { "old" } else { "new" };
        return if theme.yahoo_2004 {
            yahoo_mail_2004::mailbox(base_href, acc, sid, folder, &msgs, view, flash_info)
        } else {
            yahoo_mail::mailbox(base_href, acc, sid, folder, &msgs, view, flash_info)
        };
    }
    if theme.hotmail_explorer {
        return hotmail_explorer::mailbox(base_href, acc, sid, folder, &msgs, flash_info);
    }
    if theme.hotmail_2003 {
        return hotmail_2003::mailbox(base_href, acc, sid, folder, &msgs, flash_info, theme.hotmail_unread_only);
    }

    if theme.provider == MailProvider::Aol {
        if theme.aol_2004 { return aol_mail_2004::mailbox(base_href, acc, sid, folder, &msgs, if theme.aol_old_mail { "old" } else { "new" }, flash_info); }
        return aol_mail::mailbox(base_href, acc, sid, folder, &msgs, if theme.aol_old_mail { "old" } else { "new" }, flash_info);
    }

    let aol_you_got_mail = if theme.provider == MailProvider::Aol
        && folder.eq_ignore_ascii_case("INBOX")
        && unread_cnt > 0
    {
        format!(
            "<table width=\"100%\" border=\"1\" cellpadding=\"6\" cellspacing=\"0\" bgcolor=\"#FFF8CC\" bordercolor=\"#CC9900\">\
<tr><td><img src=\"/__retroweb__/asset/aol_mail_icon.gif\" align=\"absmiddle\" border=\"0\">&nbsp;\
<font face=\"Arial,Helvetica\" size=\"3\" color=\"#CC0000\"><b>You've Got Mail!</b></font> \
<font face=\"Arial\" size=\"2\">({unread_cnt} unread letter(s) in your New Mail box)</font></td></tr></table><br>"
        )
    } else {
        String::new()
    };

    let mut rows = String::new();
    if msgs.is_empty() {
        rows.push_str(
            "<tr><td colspan=\"5\" align=\"center\" bgcolor=\"#FFFFFF\"><br><font face=\"Verdana,Arial\" size=\"2\"><i>This folder is currently empty.</i></font><br><br></td></tr>\r\n",
        );
    } else {
        for m in &msgs {
            let icon = if m.seen {
                "/__retroweb__/icon/mail_read.gif"
            } else {
                "/__retroweb__/icon/mail_unread.gif"
            };
            let b_open = if m.seen { "" } else { "<b>" };
            let b_close = if m.seen { "" } else { "</b>" };
            let peer = if folder.eq_ignore_ascii_case("Sent") {
                &m.to
            } else {
                &m.from
            };
            let row_bg = if m.seen { "#FFFFFF" } else { "#FFFDF0" };
            rows.push_str(&format!(
                "<tr bgcolor=\"{row_bg}\">\r\n\
  <td align=\"center\" width=\"24\"><img src=\"{icon}\" width=\"16\" height=\"16\" border=\"0\" alt=\"*\"></td>\r\n\
  <td><font face=\"Verdana,Arial\" size=\"2\">{b_open}{}{b_close}</font></td>\r\n\
  <td><font face=\"Verdana,Arial\" size=\"2\"><a href=\"{base_href}/read?sid={sid}&amp;uid={}\">{b_open}{}{b_close}</a></font></td>\r\n\
  <td nowrap><font face=\"Verdana,Arial\" size=\"1\">{}</font></td>\r\n\
  <td align=\"center\" nowrap><font face=\"Verdana,Arial\" size=\"1\"><a href=\"{base_href}/delete?sid={sid}&amp;uid={}&amp;folder={}\">[Del]</a></font></td>\r\n\
</tr>\r\n",
                html_escape(peer),
                m.uid,
                html_escape(&m.subject),
                html_escape(&m.date_short),
                m.uid,
                html_escape(folder),
            ));
        }
    }

    let peer_col = if folder.eq_ignore_ascii_case("Sent") {
        "To"
    } else {
        "From"
    };

    let inner = format!(
        "{}{aol_you_got_mail}\r\n\
<table width=\"100%\" border=\"0\" cellpadding=\"4\" cellspacing=\"0\">\r\n\
  <tr><td><font face=\"Verdana,Arial\" size=\"3\" color=\"#003366\"><b>Folder: {}</b></font> <font face=\"Verdana,Arial\" size=\"1\">({} messages, {} unread)</font></td>\r\n\
      <td align=\"right\"><a href=\"{base_href}/compose?sid={sid}\"><font face=\"Verdana,Arial\" size=\"2\"><b>[+ Compose New Mail]</b></font></a> &middot; <a href=\"{base_href}/inbox?sid={sid}&amp;folder={}\"><font face=\"Verdana,Arial\" size=\"2\">[Check Mail]</font></a></td></tr>\r\n\
</table>\r\n\
<table width=\"100%\" border=\"1\" cellpadding=\"5\" cellspacing=\"0\" bordercolor=\"#99B3CC\">\r\n\
  <tr bgcolor=\"#D9E6F2\">\r\n\
    <th width=\"24\"><font face=\"Verdana,Arial\" size=\"1\">St</font></th>\r\n\
    <th align=\"left\"><font face=\"Verdana,Arial\" size=\"2\">{peer_col}</font></th>\r\n\
    <th align=\"left\"><font face=\"Verdana,Arial\" size=\"2\">Subject</font></th>\r\n\
    <th align=\"left\"><font face=\"Verdana,Arial\" size=\"2\">Date</font></th>\r\n\
    <th width=\"48\"><font face=\"Verdana,Arial\" size=\"1\">Act</font></th>\r\n\
  </tr>\r\n\
  {rows}\r\n\
</table>",
        build_flash_banner(flash_info, None),
        html_escape(folder),
        msgs.len(),
        unread_cnt,
        html_escape(folder),
    );

    wrap_webmail_chrome(theme, base_href, acc, sid, &inner)
}

#[allow(clippy::too_many_arguments)]
fn render_compose_ui(
    theme: &BrandTheme,
    base_href: &str,
    acc: &MailAccount,
    sid: &str,
    to_val: &str,
    subj_val: &str,
    body_val: &str,
    err_msg: Option<&str>,
) -> HttpResponse {
    if theme.yahoo_2004 {
        return yahoo_mail_2004::compose(base_href, acc, sid, to_val, subj_val, body_val, err_msg);
    }
    if theme.hotmail_explorer {
        return hotmail_explorer::compose(base_href, acc, sid, to_val, subj_val, body_val, err_msg);
    }
    if theme.hotmail_2003 {
        return hotmail_2003::compose(base_href, acc, sid, to_val, subj_val, body_val, err_msg);
    }
    let inner = format!(
        "{}\r\n\
<font face=\"Verdana,Arial\" size=\"3\" color=\"#003366\"><b>Compose Outgoing Message</b></font><br><br>\r\n\
<form method=\"POST\" action=\"{base_href}/send\">\r\n\
<input type=\"hidden\" name=\"action\" value=\"send\">\r\n\
<input type=\"hidden\" name=\"sid\" value=\"{sid}\">\r\n\
<table width=\"100%\" border=\"1\" cellpadding=\"6\" cellspacing=\"0\" bordercolor=\"#99B3CC\" bgcolor=\"#F7FAFC\">\r\n\
  <tr><td width=\"95\" align=\"right\"><font face=\"Verdana,Arial\" size=\"2\"><b>From:</b></font></td>\r\n\
      <td><font face=\"Verdana,Arial\" size=\"2\">{} &lt;{}&gt;</font></td></tr>\r\n\
  <tr><td align=\"right\"><font face=\"Verdana,Arial\" size=\"2\"><b>To:</b></font></td>\r\n\
      <td><input type=\"text\" name=\"to\" size=\"48\" value=\"{}\"><br>\r\n\
      <font face=\"Verdana,Arial\" size=\"1\" color=\"#555555\">Tip: Send across providers (e.g. <code>friend@hotmail.com</code>, <code>buddy@aol.com</code>, <code>user@prodigy.net</code>) or test <code>echo@{}</code>!</font></td></tr>\r\n\
  <tr><td align=\"right\"><font face=\"Verdana,Arial\" size=\"2\"><b>Subject:</b></font></td>\r\n\
      <td><input type=\"text\" name=\"subject\" size=\"48\" value=\"{}\"></td></tr>\r\n\
  <tr><td colspan=\"2\"><textarea name=\"body\" rows=\"12\" cols=\"64\" wrap=\"virtual\">{}</textarea></td></tr>\r\n\
  <tr><td colspan=\"2\"><input type=\"submit\" value=\"Send Mail Now\"> &nbsp; <a href=\"{base_href}/inbox?sid={sid}\"><font face=\"Verdana,Arial\" size=\"2\">Cancel</font></a></td></tr>\r\n\
</table>\r\n\
</form>",
        build_flash_banner(None, err_msg),
        html_escape(&acc.full_name),
        html_escape(&acc.email),
        html_escape(to_val),
        theme.provider.primary_domain(),
        html_escape(subj_val),
        html_escape(body_val),
    );
    wrap_webmail_chrome(theme, base_href, acc, sid, &inner)
}

fn render_read_message_ui(
    theme: &BrandTheme,
    base_href: &str,
    acc: &MailAccount,
    sid: &str,
    msg: &MailMessage,
) -> HttpResponse {
    let reply_subj = if msg.subject.to_ascii_lowercase().starts_with("re:") {
        msg.subject.clone()
    } else {
        format!("Re: {}", msg.subject)
    };
    let quoted: String = msg.body_text.lines().map(|l| format!("> {l}\n")).collect();
    let reply_href = format!(
        "{base_href}/compose?sid={sid}&amp;to={}&amp;subject={}&amp;quote={}",
        percent_encode_param(&crate::mail_server::extract_bare_email(&msg.from)),
        percent_encode_param(&reply_subj),
        percent_encode_param(&format!("\n\n--- Original Message ---\n{quoted}")),
    );

    if theme.yahoo_2004 {
        return yahoo_mail_2004::read(base_href, acc, sid, msg, &reply_href);
    }
    if theme.hotmail_explorer {
        return hotmail_explorer::read(base_href, acc, sid, msg, &reply_href);
    }
    if theme.hotmail_2003 {
        return hotmail_2003::read(base_href, acc, sid, msg, &reply_href);
    }
    // Opening a New Mail message marks it read; return to Old Mail so the
    // message remains visible rather than apparently disappearing.
    let back_view = if theme.provider == MailProvider::Aol && msg.folder.eq_ignore_ascii_case("INBOX") { "&amp;show=old" } else { "" };
    let inner = format!(
        "<table width=\"100%\" border=\"0\" cellpadding=\"4\" cellspacing=\"0\">\r\n\
  <tr><td><a href=\"{base_href}/inbox?sid={sid}&amp;folder={}{back_view}\"><font face=\"Verdana,Arial\" size=\"2\">&laquo; Back to {}</font></a></td>\r\n\
      <td align=\"right\"><a href=\"{reply_href}\"><font face=\"Verdana,Arial\" size=\"2\"><b>[Reply]</b></font></a> &nbsp; \
      <a href=\"{base_href}/delete?sid={sid}&amp;uid={}&amp;folder={}\"><font face=\"Verdana,Arial\" size=\"2\" color=\"#CC0000\">[Delete]</font></a></td></tr>\r\n\
</table>\r\n\
<table width=\"100%\" border=\"1\" cellpadding=\"8\" cellspacing=\"0\" bordercolor=\"#99B3CC\">\r\n\
  <tr bgcolor=\"#E8F0F8\"><td>\r\n\
    <font face=\"Verdana,Arial\" size=\"2\">\r\n\
    <b>From:</b> {}<br>\r\n\
    <b>To:</b> {}<br>\r\n\
    <b>Date:</b> {}<br>\r\n\
    <b>Subject:</b> <b>{}</b>\r\n\
    </font>\r\n\
  </td></tr>\r\n\
  <tr bgcolor=\"#FFFFFF\"><td><pre><font face=\"Courier New,Courier,monospace\" size=\"2\">{}</font></pre></td></tr>\r\n\
</table>",
        html_escape(&msg.folder),
        html_escape(&msg.folder),
        msg.uid,
        html_escape(&msg.folder),
        html_escape(&msg.from),
        html_escape(&msg.to),
        html_escape(&msg.date_rfc2822),
        html_escape(&msg.subject),
        html_escape(&msg.body_text),
    );

    wrap_webmail_chrome(theme, base_href, acc, sid, &inner)
}

async fn render_client_setup_ui(
    theme: &BrandTheme,
    base_href: &str,
    acc: &MailAccount,
    sid: &str,
    store: &MailStore,
) -> HttpResponse {
    let ports = store.active_ports.read().await.clone();
    let smtp_str = format_port_list(&ports.smtp, 2525);
    let pop3_str = format_port_list(&ports.pop3, 1110);
    let imap_str = format_port_list(&ports.imap, 1143);

    let inner = format!(
        "<font face=\"Verdana,Arial\" size=\"3\" color=\"#003366\"><b>Connect Vintage Mail Clients (SMTP / POP3 / IMAP4)</b></font><br><br>\r\n\
<font face=\"Verdana,Arial\" size=\"2\">Use these settings in <b>Outlook Express 4/5/6</b>, <b>Qualcomm Eudora</b>, <b>Netscape Mail / Communicator</b>, or <b>Claris Emailer</b> on your retro PC/Mac:</font><br><br>\r\n\
<table width=\"100%\" border=\"1\" cellpadding=\"7\" cellspacing=\"0\" bordercolor=\"#336699\" bgcolor=\"#F7FAFC\">\r\n\
  <tr><td width=\"210\"><b>E-Mail Address / Login:</b></td><td><code>{}</code></td></tr>\r\n\
  <tr><td><b>Server Hostname / IP:</b></td><td>Your RetroWeb host IP (same IP as your HTTP proxy)</td></tr>\r\n\
  <tr><td><b>Outgoing Mail (SMTP):</b></td><td>Port(s): <b><code>{smtp_str}</code></b> (AUTH PLAIN / LOGIN or local LAN relay)</td></tr>\r\n\
  <tr><td><b>Incoming Mail (POP3):</b></td><td>Port(s): <b><code>{pop3_str}</code></b> (USER/PASS + UIDL + TOP)</td></tr>\r\n\
  <tr><td><b>Incoming Mail (IMAP4rev1):</b></td><td>Port(s): <b><code>{imap_str}</code></b> (Folders: INBOX, Sent, Drafts, Trash)</td></tr>\r\n\
  <tr><td><b>SSL / TLS Required?:</b></td><td><b>No</b> (Plaintext RFC-compliant TCP for Windows 95/98 &amp; Mac OS 7/8/9!)</td></tr>\r\n\
</table>",
        html_escape(&acc.email),
    );
    wrap_webmail_chrome(theme, base_href, acc, sid, &inner)
}

fn wrap_webmail_chrome(
    theme: &BrandTheme,
    base_href: &str,
    acc: &MailAccount,
    sid: &str,
    inner_html: &str,
) -> HttpResponse {
    if theme.yahoo_2004 {
        return yahoo_mail_2004::shell(base_href, acc, sid, inner_html);
    }
    if theme.provider == MailProvider::Aol {
        if theme.aol_2004 { return aol_mail_2004::shell(base_href, acc, sid, inner_html); }
        return aol_mail::shell(base_href, acc, sid, inner_html);
    }
    if theme.hotmail_explorer {
        return hotmail_explorer::shell(base_href, acc, sid, "", "Mail Setup", inner_html, false);
    }
    if theme.hotmail_2003 {
        return hotmail_2003::shell(base_href, acc, sid, "", "Mail Setup", inner_html, false);
    }
    if theme.provider == MailProvider::Hotmail {
        return wrap_classic_hotmail(base_href, acc, sid, inner_html);
    }
    let brand = theme.provider.display_name();
    let sidebar_fg = if theme.provider == MailProvider::Hotmail {
        "#FFFFFF"
    } else {
        "#003366"
    };
    let sidebar_bg_attr = if theme.provider == MailProvider::Hotmail {
        "background=\"/__retroweb__/asset/hotmail_bg.gif\""
    } else {
        ""
    };

    let outer_open = if theme.provider == MailProvider::Hotmail { "<table width=\"100%\" height=\"100%\" border=\"0\" cellpadding=\"0\" cellspacing=\"0\"><tr height=\"1%\"><td>" } else { "" };
    let outer_mid = if theme.provider == MailProvider::Hotmail { "</td></tr><tr height=\"99%\" valign=\"top\"><td>" } else { "" };
    let outer_close = if theme.provider == MailProvider::Hotmail { "</td></tr></table>" } else { "" };
    let body_height = if theme.provider == MailProvider::Hotmail { "height=\"100%\"" } else { "" };
    let height_css = if theme.provider == MailProvider::Hotmail { "<style type=\"text/css\">html,body { height:100%; }</style>" } else { "" };
    let html = format!(
        "<!DOCTYPE HTML PUBLIC \"-//W3C//DTD HTML 3.2 Final//EN\">\r\n\
<html><head><title>{brand} -- {}</title>{height_css}</head>\r\n\
<body bgcolor=\"#FFFFFF\" text=\"#000000\" link=\"#003366\" vlink=\"#666666\" topmargin=\"0\" leftmargin=\"0\" marginwidth=\"0\" marginheight=\"0\">\r\n\
{outer_open}<table width=\"100%\" border=\"0\" cellpadding=\"6\" cellspacing=\"0\" bgcolor=\"{}\">\r\n\
  <tr>\r\n\
    <td><a href=\"{base_href}/inbox?sid={sid}\"><img src=\"{}\" border=\"0\" alt=\"{brand}\"></a></td>\r\n\
    <td align=\"right\"><font face=\"Verdana,Arial\" size=\"2\" color=\"#FFCC00\"><b>{}</b></font><br>\r\n\
    <font face=\"Verdana,Arial\" size=\"1\" color=\"#FFFFFF\">Signed in as <b>{}</b> &middot; \
    <a href=\"{}\"><font color=\"#FFCC00\">Portal Home</font></a> &middot; \
    <a href=\"{base_href}/logout?sid={sid}\"><font color=\"#FFCC00\">Sign Out</font></a></font></td>\r\n\
  </tr>\r\n\
</table>\r\n\
{outer_mid}<table width=\"100%\" {body_height} border=\"0\" cellpadding=\"10\" cellspacing=\"0\">\r\n\
  <tr valign=\"top\">\r\n\
    <td width=\"165\" bgcolor=\"{}\" {sidebar_bg_attr}>\r\n\
      <table width=\"100%\" border=\"0\" cellpadding=\"4\" cellspacing=\"1\">\r\n\
        <tr bgcolor=\"{}\"><td align=\"center\"><a href=\"{base_href}/compose?sid={sid}\"><font face=\"Verdana,Arial\" size=\"2\" color=\"{}\"><b>Compose Mail</b></font></a></td></tr>\r\n\
      </table><br>\r\n\
      <font face=\"Verdana,Arial\" size=\"2\" color=\"{sidebar_fg}\">\r\n\
      <b>Folders</b><br>\r\n\
      &bull; <a href=\"{base_href}/inbox?sid={sid}&amp;folder=INBOX\"><font color=\"{sidebar_fg}\"><b>Inbox</b></font></a><br>\r\n\
      &bull; <a href=\"{base_href}/inbox?sid={sid}&amp;folder=Sent\"><font color=\"{sidebar_fg}\">Sent Messages</font></a><br>\r\n\
      &bull; <a href=\"{base_href}/inbox?sid={sid}&amp;folder=Drafts\"><font color=\"{sidebar_fg}\">Drafts</font></a><br>\r\n\
      &bull; <a href=\"{base_href}/inbox?sid={sid}&amp;folder=Trash\"><font color=\"{sidebar_fg}\">Trash Can</font></a><br><br>\r\n\
      <b>Tools</b><br>\r\n\
      &bull; <a href=\"{base_href}/setup?sid={sid}\"><font color=\"{sidebar_fg}\">POP3 / IMAP Setup</font></a><br>\r\n\
      &bull; <a href=\"{base_href}/logout?sid={sid}\"><font color=\"{sidebar_fg}\">Sign Out</font></a><br>\r\n\
      </font>\r\n\
    </td>\r\n\
    <td bgcolor=\"#FFFFFF\">{inner_html}</td>\r\n\
  </tr>\r\n\
</table>{outer_close}</body></html>\r\n",
        html_escape(&acc.email),
        theme.banner_bg,
        theme.logo_asset,
        theme.tagline,
        html_escape(&acc.email),
        theme.portal_url,
        theme.sidebar_bg,
        theme.accent_bg,
        theme.accent_fg,
    );

    HttpResponse::ok("text/html; charset=utf-8", html, "emulated-webmail")
}

// Flat content-sized tables work in IE3, which mishandles nested percentage
// heights and distributes blank space above and between the old table rows.
fn wrap_classic_hotmail(base: &str, acc: &MailAccount, sid: &str, inner: &str) -> HttpResponse {
    let email = html_escape(&acc.email);
    let inner = inner.replace("&middot;", "|");
    let html = format!(r##"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 3.2 Final//EN">
<html><head><title>MSN Hotmail -- {email}</title></head>
<body bgcolor="#FFFFFF" text="#000000" link="#003366" vlink="#666666" topmargin="0" leftmargin="0" marginwidth="0" marginheight="0">
<table width="100%" border="0" cellpadding="0" cellspacing="0">
<tr><td colspan="2" bgcolor="#003366" valign="top"><table width="100%" border="0" cellpadding="6" cellspacing="0"><tr>
<td><a href="{base}/inbox?sid={sid}"><img src="/__retroweb__/asset/hotmail_logo.gif" border="0" alt="MSN Hotmail"></a></td>
<td align="right"><font face="Verdana,Arial" size="2" color="#FFCC00"><b>The World's FREE Web-Based E-Mail</b></font><br>
<font face="Verdana,Arial" size="1" color="#FFFFFF">Signed in as <b>{email}</b> | <a href="http://www.msn.com/"><font color="#FFCC00">Portal Home</font></a> | <a href="{base}/logout?sid={sid}"><font color="#FFCC00">Sign Out</font></a></font></td>
</tr></table></td></tr>
<tr valign="top"><td width="165" valign="top" bgcolor="#336699" background="/__retroweb__/asset/hotmail_bg.gif"><table width="100%" border="0" cellpadding="8" cellspacing="0"><tr><td>
<table width="100%" border="0" cellpadding="4" cellspacing="1"><tr bgcolor="#FFCC00"><td align="center"><a href="{base}/compose?sid={sid}"><font face="Verdana,Arial" size="2" color="#003366"><b>Compose Mail</b></font></a></td></tr></table><br>
<font face="Verdana,Arial" size="2" color="#FFFFFF"><b>Folders</b><br>
- <a href="{base}/inbox?sid={sid}&amp;folder=INBOX"><font color="#FFFFFF"><b>Inbox</b></font></a><br>
- <a href="{base}/inbox?sid={sid}&amp;folder=Sent"><font color="#FFFFFF">Sent Messages</font></a><br>
- <a href="{base}/inbox?sid={sid}&amp;folder=Drafts"><font color="#FFFFFF">Drafts</font></a><br>
- <a href="{base}/inbox?sid={sid}&amp;folder=Trash"><font color="#FFFFFF">Trash Can</font></a><br><br>
<b>Tools</b><br>
- <a href="{base}/setup?sid={sid}"><font color="#FFFFFF">POP3 / IMAP Setup</font></a><br>
- <a href="{base}/logout?sid={sid}"><font color="#FFFFFF">Sign Out</font></a></font>
</td></tr></table></td><td valign="top" bgcolor="#FFFFFF"><table width="100%" border="0" cellpadding="10" cellspacing="0"><tr><td>{inner}</td></tr></table></td></tr>
</table></body></html>"##);
    HttpResponse::ok("text/html; charset=utf-8", html, "emulated-webmail")
}

fn build_flash_banner(info: Option<&str>, err: Option<&str>) -> String {
    let mut out = String::new();
    if let Some(msg) = info {
        out.push_str(&format!(
            "<table width=\"100%\" border=\"1\" cellpadding=\"6\" cellspacing=\"0\" bgcolor=\"#E6F9EC\" bordercolor=\"#2E8B57\"><tr><td><font face=\"Verdana,Arial\" size=\"2\" color=\"#145A32\"><b>{}</b></font></td></tr></table><br>",
            html_escape(msg)
        ));
    }
    if let Some(msg) = err {
        out.push_str(&format!(
            "<table width=\"100%\" border=\"1\" cellpadding=\"6\" cellspacing=\"0\" bgcolor=\"#FDEDEC\" bordercolor=\"#C0392B\"><tr><td><font face=\"Verdana,Arial\" size=\"2\" color=\"#922B21\"><b>{}</b></font></td></tr></table><br>",
            html_escape(msg)
        ));
    }
    out
}

fn format_port_list(ports: &[u16], fallback: u16) -> String {
    if ports.is_empty() {
        fallback.to_string()
    } else {
        ports
            .iter()
            .map(|p| p.to_string())
            .collect::<Vec<_>>()
            .join(" or ")
    }
}

fn percent_encode_param(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn _keep_btreemap_import(_: BTreeMap<String, String>) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_hotmail_only_uses_explorer_layout_for_capable_browsers() {
        assert!(super::supports_explorer_mail("Mozilla/4.0 (compatible; MSIE 4.0; Windows 95)"));
        assert!(super::supports_explorer_mail("Mozilla/4.0 (compatible; MSIE 5.5; Windows NT 5.0)"));
        assert!(super::supports_explorer_mail("Mozilla/5.0 (X11; Linux x86_64)"));
        assert!(!super::supports_explorer_mail("Mozilla/2.0 (compatible; MSIE 3.02; Windows 3.1)"));
        assert!(!super::supports_explorer_mail("Mozilla/4.7 [en] (Win98; I)"));
        assert!(!super::supports_explorer_mail(""));
    }

    #[test]
    fn test_webmail_routing_matches_hotmail_aol_prodigy_mindspring() {
        assert_eq!(
            match_webmail_route("www.hotmail.com", "/"),
            Some((MailProvider::Hotmail, "/".to_string()))
        );
        assert_eq!(
            match_webmail_route("lc2.law5.hotmail.passport.com", "/cgi-bin/login"),
            Some((MailProvider::Hotmail, "/cgi-bin/login".to_string()))
        );
        assert_eq!(
            match_webmail_route("www.aol.com", "/netmail/signup"),
            Some((MailProvider::Aol, "/signup".to_string()))
        );
        assert_eq!(
            match_webmail_route("www.aol.com", "/"),
            None // root `www.aol.com/` stays the AOL portal startpage!
        );
        assert_eq!(
            match_webmail_route("mail.prodigy.net", "/"),
            Some((MailProvider::Prodigy, "/".to_string()))
        );
        assert_eq!(
            match_webmail_route("www.prodigy.com", "/mail/compose?to=bob@hotmail.com"),
            Some((
                MailProvider::Prodigy,
                "/compose?to=bob@hotmail.com".to_string()
            ))
        );
    }
}
