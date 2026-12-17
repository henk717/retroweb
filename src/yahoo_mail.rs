//! Yahoo! Mail for the 1999 portal era.
//!
//! Provenance, because it matters here: `mail.yahoo.com` has **no Wayback
//! capture at all** -- the whole host sat behind `login.yahoo.com`, and the
//! archiver never authenticated. The sign-in page this node serves is therefore
//! the real archived `login.yahoo.com/config/mail` (4 Oct 2002, the closest
//! capture to this era, which is exactly the page `mail.yahoo.com` redirected
//! to); it is rendered by `yahoo_home::mail_login`, which retargets the archived
//! form onto this node. The mailbox chrome below is built from that archived
//! page's own visual language -- `arial size=2`, 600px tables, the purple
//! `#7A75C9` heading bars -- since no post-login screen was ever captured.
//!
//! Message operations are this node's existing local MailStore, never the real
//! Yahoo: sign-in, folders, reading, composing and deleting all work against the
//! same accounts POP3/IMAP serve.

use super::{build_flash_banner, percent_encode_param};
use crate::http_wire::{html_escape, HttpResponse};
use crate::mail_server::{MailAccount, MailMessage};

const A: &str = "/__retroweb__/asset";

/// Purple-and-grey mail chrome: wordmark, tab strip, then the caller's body.
pub(super) fn shell(base: &str, acc: &MailAccount, sid: &str, inner: &str) -> HttpResponse {
    let name = html_escape(&acc.email);
    let html = format!(
        r##"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 3.2 Final//EN">
<html><head><title>Yahoo! Mail</title></head>
<body bgcolor="#FFFFFF" text="#000000" link="#0000CC" vlink="#660066" topmargin="4" leftmargin="4">
<table width="600" border="0" cellpadding="0" cellspacing="0"><tr valign="bottom">
<td><a href="{base}/inbox?sid={sid}"><img src="{A}/99_logo.gif" width="147" height="31" border="0" alt="Yahoo!"></a>
<font face="Arial,Helvetica" size="5" color="#7A75C9"><b>Mail</b></font></td>
<td align="right" nowrap><font face="Arial,Helvetica" size="2">Welcome, <b>{name}</b>!<br>
<a href="{base}/compose?sid={sid}">Compose</a> - <a href="{base}/setup?sid={sid}">Options</a> -
<a href="{base}/logout?sid={sid}">Sign Out</a></font></td></tr></table>
<table width="600" border="0" cellpadding="3" cellspacing="0">
<tr bgcolor="#7A75C9"><td colspan="2"><font face="Arial,Helvetica" size="2" color="#FFFFFF"><b>
<a href="{base}/inbox?sid={sid}&amp;folder=INBOX&amp;show=new"><font color="#FFFFFF"><b>New Mail</b></font></a> &nbsp;|&nbsp;
<a href="{base}/inbox?sid={sid}&amp;folder=INBOX&amp;show=old"><font color="#FFFFFF"><b>Old Mail</b></font></a> &nbsp;|&nbsp;
<a href="{base}/inbox?sid={sid}&amp;folder=Sent"><font color="#FFFFFF"><b>Sent Mail</b></font></a> &nbsp;|&nbsp;
<a href="{base}/inbox?sid={sid}&amp;folder=Drafts"><font color="#FFFFFF"><b>Drafts</b></font></a> &nbsp;|&nbsp;
<a href="{base}/inbox?sid={sid}&amp;folder=Trash"><font color="#FFFFFF"><b>Trash</b></font></a>
</b></font></td><td align="right" bgcolor="#EEEEEE" nowrap><font face="Arial,Helvetica" size="2">
<a href="{base}/compose?sid={sid}"><b>Compose</b></a></font></td></tr></table>
{inner}
<hr size="1" noshade>
<font face="Arial,Helvetica" size="1">
<a href="{base}/inbox?sid={sid}">Mailbox</a> - <a href="{base}/setup?sid={sid}">Mail Options</a> -
<a href="{base}/logout?sid={sid}">Sign Out</a><br>
Copyright &copy; 1999 Yahoo! Inc. All rights reserved.</font>
</body></html>"##,
    );
    HttpResponse::ok("text/html; charset=utf-8", html.into_bytes(), "emulated-webmail")
}

/// Folder view. The archived mailbox led with the unread count, kept the list in
/// a bordered table with a checkbox per message, and put the actions under it.
pub(super) fn mailbox(
    base: &str,
    acc: &MailAccount,
    sid: &str,
    folder: &str,
    msgs: &[MailMessage],
    view: &str,
    flash: Option<&str>,
) -> HttpResponse {
    let is_inbox = folder.eq_ignore_ascii_case("INBOX");
    let shown: Vec<&MailMessage> = msgs
        .iter()
        .filter(|m| !is_inbox || (view == "old" && m.seen) || (view != "old" && !m.seen))
        .collect();
    let unread = msgs.iter().filter(|m| !m.seen).count();
    let label = if is_inbox {
        if view == "old" { "Old Mail" } else { "New Mail" }
    } else if folder.eq_ignore_ascii_case("Sent") {
        "Sent Mail"
    } else if folder.eq_ignore_ascii_case("Trash") {
        "Trash"
    } else if folder.eq_ignore_ascii_case("Drafts") {
        "Drafts"
    } else {
        folder
    };
    let mut rows = String::new();
    for m in &shown {
        let peer = if folder.eq_ignore_ascii_case("Sent") { &m.to } else { &m.from };
        rows.push_str(&format!(
            r#"<tr bgcolor="{bg}"><td width="16" align="center"><input type="checkbox" name="select_{uid}" value="1"></td>
<td nowrap><font face="Arial,Helvetica" size="2">{date}</font></td>
<td nowrap><font face="Arial,Helvetica" size="2">{from}</font></td>
<td><font face="Arial,Helvetica" size="2"><a href="{base}/read?sid={sid}&amp;uid={uid}"><b>{subj}</b></a></font></td></tr>"#,
            bg = if m.seen { "#FFFFFF" } else { "#FFFFCC" },
            uid = m.uid,
            date = html_escape(&m.date_short),
            from = html_escape(peer),
            subj = html_escape(if m.subject.is_empty() { "(no subject)" } else { &m.subject }),
        ));
    }
    if rows.is_empty() {
        rows.push_str(
            "<tr><td colspan=\"4\" align=\"center\"><font face=\"Arial,Helvetica\" size=\"2\">\
             <b>There are no messages in this folder.</b></font></td></tr>",
        );
    }
    let folder_q = percent_encode_param(folder);
    let flash = build_flash_banner(flash, None);
    let lead = if is_inbox && view != "old" {
        // The archived mailbox never said "0 new messages": with nothing waiting
        // it simply reported the folder.
        if unread == 0 {
            "<font face=\"Arial,Helvetica\" size=\"2\"><b>You have no new mail.</b></font>".to_string()
        } else {
            format!(
                "<font face=\"Arial,Helvetica\" size=\"2\"><b>You have {unread} new message{plural}.</b></font>",
                plural = if unread == 1 { "" } else { "s" }
            )
        }
    } else {
        format!(
            "<font face=\"Arial,Helvetica\" size=\"2\">{n} message{n2} in {label_esc}</font>",
            n = shown.len(),
            n2 = if shown.len() == 1 { "" } else { "s" },
            label_esc = html_escape(label),
        )
    };
    let inner = format!(
        r##"<table width="600" border="0" cellpadding="2" cellspacing="0"><tr><td>{lead}<br>{flash}</td></tr></table>
<form method="POST" action="{base}/delete-selected">
<input type="hidden" name="sid" value="{sid}">
<input type="hidden" name="folder" value="{folder_field}">
<input type="hidden" name="show" value="{view_esc}">
<table width="600" border="1" cellspacing="0" cellpadding="3" bordercolor="#7A75C9">
<tr bgcolor="#EEEEEE"><td colspan="4"><font face="Arial,Helvetica" size="2"><b>{label_esc}</b></font></td></tr>
<tr bgcolor="#7A75C9"><td><font face="Arial" size="1" color="#FFFFFF"><b>&nbsp;</b></font></td>
<td><font face="Arial" size="1" color="#FFFFFF"><b>Date</b></font></td>
<td><font face="Arial" size="1" color="#FFFFFF"><b>{from_to}</b></font></td>
<td><font face="Arial" size="1" color="#FFFFFF"><b>Subject</b></font></td></tr>
{rows}</table>
<table width="600" border="0" cellpadding="3" cellspacing="0"><tr><td nowrap>
<font face="Arial,Helvetica" size="2">
<input type="submit" name="op" value="Delete"> &nbsp;
<input type="submit" name="op" value="Mark Unread"> &nbsp;
<a href="{base}/inbox?sid={sid}&amp;folder={folder_q}&amp;show={view_esc}">Check Mail</a> &nbsp;|&nbsp;
<a href="{base}/compose?sid={sid}">Compose</a>
</font></td><td align="right"><font face="Arial,Helvetica" size="1">
{shown_n} of {total} messages</font></td></tr></table>
</form>"##,
        lead = lead,
        flash = flash,
        folder_field = html_escape(folder),
        view_esc = html_escape(view),
        label_esc = html_escape(label),
        from_to = if folder.eq_ignore_ascii_case("Sent") { "To" } else { "From" },
        shown_n = shown.len(),
        total = msgs.len(),
    );
    shell(base, acc, sid, &inner)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mail_server::MailProvider;

    fn acc() -> MailAccount {
        MailAccount {
            email: "ionut.chitu@yahoo.com".into(),
            username: "ionut.chitu".into(),
            domain: "yahoo.com".into(),
            full_name: "Ionut Chitu".into(),
            provider: MailProvider::Yahoo,
            salt: "s".into(),
            password_hash: "h".into(),
            created_date: "2004-06-07".into(),
            messenger_contacts: Vec::new(),
            messenger_contact_names: std::collections::HashMap::new(),
            messenger_groups: std::collections::HashMap::new(),
            messenger_contact_groups: std::collections::HashMap::new(),
        }
    }

    fn msg(uid: u64, folder: &str, seen: bool, subject: &str) -> MailMessage {
        MailMessage {
            uid,
            folder: folder.into(),
            from: "supplier@kagi.com".into(),
            to: "ionut.chitu@yahoo.com".into(),
            subject: subject.into(),
            date_rfc2822: "Thu, 28 Apr 2005 06:46:00 -0700".into(),
            date_short: "Thu, 4/28/05, 6:46 AM".into(),
            internal_date: "28-Apr-2005".into(),
            body_text: "Body of the message.".into(),
            raw_rfc822: "From: supplier@kagi.com\r\n\r\nBody\r\n".into(),
            seen,
            deleted: false,
        }
    }

    fn body(r: &HttpResponse) -> String {
        String::from_utf8_lossy(&r.body).to_string()
    }
    #[test]
    fn shell_is_the_1999_yahoo_mail_frame() {
        let b = body(&shell("http://mail.yahoo.com", &acc(), "sid1", "<p>hi</p>"));
        assert!(b.contains("Yahoo! Mail"), "no brand");
        assert!(b.contains("99_logo.gif"), "archived wordmark missing");
        assert!(b.contains("ionut.chitu@yahoo.com"), "account not shown");
        assert!(b.contains("/inbox?sid=sid1"), "inbox link missing");
        assert!(b.contains("/compose?sid=sid1"), "compose link missing");
        assert!(b.contains("/logout?sid=sid1"), "sign out link missing");
        assert!(b.contains("<p>hi</p>"), "inner body not embedded");
        assert!(b.contains("Copyright &copy; 1999 Yahoo! Inc."), "era footer missing");
    }

    #[test]
    fn unread_row_is_flagged_and_counted() {
        let r = mailbox(
            "http://mail.yahoo.com",
            &acc(),
            "sid2",
            "INBOX",
            &[msg(1, "INBOX", false, "News for Neowin"), msg(2, "INBOX", true, "Read one")],
            "new",
            Some("Message sent"),
        );
        let b = body(&r);
        assert!(b.contains("You have 1 new message"), "new-mail count wrong: {b}");
        assert!(b.contains("News for Neowin"), "unread subject missing");
        assert!(b.contains("read?sid=sid2&amp;uid=1"), "read link missing");
        assert!(b.contains("Message sent"), "flash banner missing");
        assert!(!b.contains("Read one"), "view=new must hide seen mail");
    }

    #[test]
    fn old_view_and_folders_render_the_right_columns() {
        let b = body(&mailbox(
            "http://mail.yahoo.com",
            &acc(),
            "s",
            "Sent",
            &[msg(9, "Sent", true, "so it goes")],
            "old",
            None,
        ));
        assert!(b.contains("so it goes"), "subject missing");
        assert!(b.contains("<b>To</b>"), "Sent folder should head the To column");
        assert!(b.contains("Trash"), "folder rail missing");
    }

    #[test]
    fn every_action_stays_on_this_node() {
        let b = body(&mailbox("http://mail.yahoo.com", &acc(), "s", "INBOX", &[], "new", None));
        assert!(b.contains("action=\"http://mail.yahoo.com/delete-selected\""), "delete must post to the webmail handler");
        assert!(!b.contains("action=\"http://login.yahoo.com"), "form escapes to the real host");
    }
}
