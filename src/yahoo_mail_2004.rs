//! Yahoo! Mail for the 2004 portal era: the tabbed, folder-rail "Yahoo! Mail"
//! layout that replaced the old mailbox -- the design Yahoo shipped as Mail Beta
//! in 2004/2005 and that Windows XP and later clients get from this node.
//!
//! As in `yahoo_mail.rs`, the sign-in page is the real archived
//! `login.yahoo.com/config/mail` (22 Jun 2004) rendered by
//! `yahoo_home::mail_login`. No post-login Yahoo screen exists in the archive --
//! the host was never crawled behind authentication -- so this mailbox chrome is
//! a reconstruction from a period screen capture of the service: the purple
//! `YAHOO! MAIL` wordmark over a folder rail (Inbox, Drafts, Sent, Spam, Trash,
//! then Contacts, Calendar, Notepad, RSS feeds), a folder tab naming the current
//! view and its message count, an action bar, and a three-column message list
//! with a checkbox and a flag cell per row.
//!
//! Message operations are this node's existing local MailStore, never real Yahoo.

use super::{build_flash_banner, percent_encode_param};
use crate::http_wire::{html_escape, HttpResponse};
use crate::mail_server::{MailAccount, MailMessage};

const A: &str = "/__retroweb__/asset";

const CSS: &str = "\
body,td,div,input,select,textarea{font-family:Verdana,Tahoma,Arial,sans-serif;font-size:11px}\
a{color:#264b8c;text-decoration:none}\
a:hover{text-decoration:underline}\
.hdr{background:#ffffff;border-bottom:1px solid #c9c9c9}\
.rail{background:#eef1f8;border-right:1px solid #c9c9c9;padding:8px}\
.rail div.grp{margin-top:12px}\
.fld{line-height:19px}\
.tab{background:#dbe4f0;border:1px solid #a4b6cd;border-bottom:none;padding:4px 10px}\
.tabhere{background:#ffffff;border:1px solid #a4b6cd;border-bottom:1px solid #ffffff;padding:4px 10px}\
.bar{background:#f4f7fb;border-top:1px solid #a4b6cd;border-bottom:1px solid #a4b6cd;padding:5px}\
.hd td{background:#dbe4f0;color:#264b8c;text-align:left;padding:3px 4px;border-bottom:1px solid #a4b6cd}\
.rw td{padding:3px 4px;border-bottom:1px solid #e4e9f0}\
.unread td{background:#ffffe3}\
.cnt{color:#6b6b6b}\
.btn{border:1px solid #7f9db9;background:#e8eef7;padding:4px 6px;color:#264b8c}\
.btn a{display:block;color:#264b8c;text-decoration:none}\
.fields{background:#f4f7fb}\
.fields td{padding:5px;border-bottom:1px solid #dbe4f0}\
.msgbody{padding:10px;font-size:12px;line-height:1.4}";

/// Folders as the 2004 rail listed them, with the store folder each one reads.
const FOLDERS: &[(&str, &str)] = &[
    ("Inbox", "INBOX"),
    ("Drafts", "Drafts"),
    ("Sent", "Sent"),
    ("Spam", "Spam"),
    ("Trash", "Trash"),
];

pub(super) fn shell(base: &str, acc: &MailAccount, sid: &str, inner: &str) -> HttpResponse {
    let name = html_escape(&acc.email);
    let mut rail = String::new();
    for (label, folder) in FOLDERS {
        let tail = if *folder == "Spam" || *folder == "Trash" {
            format!(
                " <a href=\"{base}/empty?sid={sid}&amp;folder={fq}\" class=cnt>Empty</a>",
                fq = percent_encode_param(folder)
            )
        } else {
            String::new()
        };
        rail.push_str(&format!(
            "<div class=fld><img src=\"{A}/04_mail.gif\" width=\"16\" height=\"14\" border=\"0\" alt=\"\"> \
             <a href=\"{base}/inbox?sid={sid}&amp;folder={fq}\">{label}</a>{tail}</div>",
            fq = percent_encode_param(folder),
        ));
    }
    let html = format!(
        r##"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 4.01 Transitional//EN">
<html><head><title>Yahoo! Mail ({name})</title>
<meta http-equiv="Content-Type" content="text/html; charset=utf-8">
<style type="text/css"><!--{css}--></style></head>
<body bgcolor="#ffffff" topmargin="0" leftmargin="0" marginwidth="0" marginheight="0">
<table width="100%" cellpadding="0" cellspacing="0" border="0" class=hdr><tr>
<td valign="middle" nowrap><a href="{base}/inbox?sid={sid}"><img src="{A}/04_maillogo.gif" width="250" height="34" border="0" alt="Yahoo! Mail"></a></td>
<td valign="middle">&nbsp;&nbsp;<b>Welcome, {name}</b> &nbsp;<span class=cnt>|</span>&nbsp;
<a href="{base}/logout?sid={sid}">Sign Out</a>, <a href="{base}/setup?sid={sid}">My Account</a></td>
<td align="right" valign="middle" nowrap>
<a href="http://www.yahoo.com/">Yahoo!</a> &nbsp;|&nbsp; <a href="http://my.yahoo.com/">My Yahoo!</a> &nbsp;|&nbsp;
<a href="http://www.yahoo.com/news">News</a> &nbsp;&nbsp;
<form method="get" action="http://search.yahoo.com/bin/search" style="display:inline;margin:0">
<input type="text" name="p" size="14" value="Search the Web" onfocus="this.value=''">&nbsp;
<input type="submit" value="Search"></form></td></tr></table>
<table width="100%" cellpadding="0" cellspacing="0" border="0"><tr valign="top">
<td class=rail width="150" nowrap>
<table width="100%" cellpadding="0" cellspacing="3" border="0">
<tr><td class=btn bgcolor="#e8eef7" align="center" nowrap><a href="{base}/inbox?sid={sid}"><b>Check Mail</b></a></td></tr>
<tr><td class=btn bgcolor="#e8eef7" align="center" nowrap><a href="{base}/compose?sid={sid}"><b>Compose</b></a></td></tr>
</table>
<div class=grp><b>Mail Folders</b></div>
{rail}
<div class=grp><a href="{base}/setup?sid={sid}">Contacts</a><br>
<a href="{base}/setup?sid={sid}">Calendar</a><br>
<a href="{base}/setup?sid={sid}">Notepad</a></div>
<div class=grp><b>My Folders</b><br><span class=cnt>none yet</span></div>
</td>
<td width="100%">{inner}</td></tr></table>
<table width="100%" cellpadding="6" cellspacing="0" border="0"><tr><td class=cnt>
Yahoo! Mail &nbsp;|&nbsp; <a href="http://mail.yahoo.com/">Refresh</a> &nbsp;|&nbsp;
<a href="{base}/logout?sid={sid}">Sign Out</a><br>
Copyright &copy; 2004 Yahoo! Inc. All rights reserved. Mail delivery and POP3/IMAP4
service are provided by this RetroWeb node.
</td></tr></table></body></html>"##,
        css = CSS,
    );
    HttpResponse::ok("text/html; charset=utf-8", html.into_bytes(), "emulated-webmail")
}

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
    let label = FOLDERS
        .iter()
        .find(|(_, f)| f.eq_ignore_ascii_case(folder))
        .map(|(l, _)| *l)
        .unwrap_or(folder);
    let tabs = ["Inbox", "Drafts", "Sent", "Spam", "Trash"];
    let mut tabrow = String::new();
    for t in tabs {
        let here = t.eq_ignore_ascii_case(label);
        let cls = if here { "tabhere" } else { "tab" };
        tabrow.push_str(&format!(
            "<td class={cls} nowrap><a href=\"{base}/inbox?sid={sid}&amp;folder={fq}\"><b>{t}</b></a>{}",
            // The Mail Beta tab read e.g. "Sent 58 messages": the folder total,
            // with the unread count called out next to it.
            if here {
                let unread = msgs.iter().filter(|m| !m.seen).count();
                format!(
                    " <span class=cnt>{} message{}{}</span>",
                    msgs.len(),
                    if msgs.len() == 1 { "" } else { "s" },
                    if unread > 0 {
                        format!(" ({unread} unread)")
                    } else {
                        String::new()
                    }
                )
            } else {
                String::new()
            },
            fq = percent_encode_param(t),
        ));
    }
    let mut rows = String::new();
    for m in &shown {
        let peer = if folder.eq_ignore_ascii_case("Sent") { &m.to } else { &m.from };
        rows.push_str(&format!(
            r#"<tr class="{cls}"><td width="18" align="center"><input type="checkbox" name="select_{uid}" value="1"></td>
<td width="16" align="center"><img src="/__retroweb__/icon/mail_{state}.gif" width="16" height="16" border="0" alt=""></td>
<td width="24%" nowrap>{from}</td>
<td><a href="{base}/read?sid={sid}&amp;uid={uid}">{subj}</a></td>
<td width="18%" nowrap align="right">{date}</td></tr>"#,
            cls = if m.seen { "rw" } else { "rw unread" },
            uid = m.uid,
            state = if m.seen { "read" } else { "unread" },
            from = html_escape(peer),
            subj = html_escape(if m.subject.is_empty() { "(no subject)" } else { &m.subject }),
            date = html_escape(&m.date_short),
        ));
    }
    if rows.is_empty() {
        rows.push_str("<tr class=rw><td colspan=5>No messages in this folder.</td></tr>");
    }
    let flash = build_flash_banner(flash, None);
    let folder_field = html_escape(folder);
    let inner = format!(
        r##"<table width="100%" cellpadding="0" cellspacing="0" border="0"><tr>
{tabrow}<td width="100%"></td></tr></table>
<form method="POST" action="{base}/delete-selected">
<input type="hidden" name="sid" value="{sid}">
<input type="hidden" name="folder" value="{folder_field}">
<input type="hidden" name="show" value="{view_esc}">
<table width="100%" cellpadding="0" cellspacing="0" border="0" class=bar><tr><td nowrap>
<input type="submit" name="op" value="Delete"> &nbsp;
<a href="{base}/compose?sid={sid}">Compose</a> &nbsp;
<a href="{base}/inbox?sid={sid}&amp;folder={folder_q}&amp;show={view_esc}">Check Mail</a> &nbsp;
<a href="{base}/inbox?sid={sid}&amp;folder={folder_q}&amp;show=old">View: Old</a> &nbsp;
<a href="{base}/setup?sid={sid}">Options</a> &nbsp; <a href="http://help.yahoo.com/">Help</a>
</td><td align="right" class=cnt>{shown_n} of {total}&nbsp;</td></tr></table>
{flash}
<table width="100%" cellpadding="0" cellspacing="0" border="0">
<tr class=hd><td>&nbsp;</td><td>&nbsp;</td><td>{from_to}</td><td>Subject</td><td align="right">Received</td></tr>
{rows}</table>
<table width="100%" cellpadding="6" cellspacing="0" border="0"><tr>
<td><input type="submit" name="op" value="Delete"></td>
<td align="right" class=cnt>Message {shown_n} through {shown_n} of {total}</td></tr></table>
</form>"##,
        tabrow = tabrow,
        folder_field = folder_field,
        view_esc = html_escape(view),
        folder_q = percent_encode_param(folder),
        shown_n = shown.len(),
        total = msgs.len(),
        from_to = if folder.eq_ignore_ascii_case("Sent") { "To" } else { "From" },
    );
    shell(base, acc, sid, &inner)
}


/// Keep the newer mailbox tab, action bar and folder rail on message views.
fn view_tab(label: &str) -> String {
    format!(
        r#"<table width="100%" cellpadding="0" cellspacing="0" border="0"><tr>
<td class=tabhere nowrap><b>{}</b></td><td width="100%">&nbsp;</td></tr></table>"#,
        html_escape(label)
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn compose(
    base: &str,
    acc: &MailAccount,
    sid: &str,
    to: &str,
    subject: &str,
    message: &str,
    error: Option<&str>,
) -> HttpResponse {
    let tab = view_tab("Compose");
    let flash = build_flash_banner(None, error);
    let inner = format!(
        r##"{tab}
<form method="POST" action="{base}/send" style="margin:0">
<input type="hidden" name="sid" value="{sid}">
<input type="hidden" name="action" value="send">
<table width="100%" cellpadding="5" cellspacing="0" border="0" class=bar bgcolor="#f4f7fb"><tr>
<td nowrap><input type="submit" value="Send"> &nbsp;
<a href="{base}/inbox?sid={sid}">Cancel</a></td></tr></table>
{flash}
<table width="100%" cellpadding="5" cellspacing="0" border="0" class=fields bgcolor="#f4f7fb">
<tr><td width="80" align="right" nowrap><b>From:</b></td><td>{name} &lt;{email}&gt;</td></tr>
<tr><td align="right" nowrap><b>To:</b></td><td><input type="text" name="to" size="48" style="width:95%" value="{to}"></td></tr>
<tr><td align="right" nowrap><b>Subject:</b></td><td><input type="text" name="subject" size="48" style="width:95%" value="{subject}"></td></tr>
</table>
<table width="100%" cellpadding="6" cellspacing="0" border="0"><tr><td>
<textarea name="body" rows="15" cols="55" style="width:98%" wrap="virtual">{message}</textarea>
</td></tr></table>
<table width="100%" cellpadding="5" cellspacing="0" border="0" class=bar bgcolor="#f4f7fb"><tr>
<td><input type="submit" value="Send"> &nbsp; <a href="{base}/inbox?sid={sid}">Cancel</a></td></tr></table>
</form>"##,
        name = html_escape(&acc.full_name),
        email = html_escape(&acc.email),
        to = html_escape(to),
        subject = html_escape(subject),
        message = html_escape(message),
    );
    shell(base, acc, sid, &inner)
}

pub(super) fn read(
    base: &str,
    acc: &MailAccount,
    sid: &str,
    msg: &MailMessage,
    reply_href: &str,
) -> HttpResponse {
    let tab = view_tab("Read Message");
    let folder = percent_encode_param(&msg.folder);
    // Reading an inbox message changes its status to old/read.
    let back = if msg.folder.eq_ignore_ascii_case("INBOX") { "&amp;show=old" } else { "" };
    let inner = format!(
        r##"{tab}
<table width="100%" cellpadding="5" cellspacing="0" border="0" class=bar bgcolor="#f4f7fb"><tr>
<td nowrap><a href="{base}/inbox?sid={sid}&amp;folder={folder}{back}">Back to {folder_label}</a> &nbsp;|&nbsp;
<a href="{reply_href}"><b>Reply</b></a> &nbsp;|&nbsp;
<a href="{base}/delete?sid={sid}&amp;uid={uid}&amp;folder={folder}{back}">Delete</a></td></tr></table>
<table width="100%" cellpadding="5" cellspacing="0" border="0" class=fields bgcolor="#f4f7fb">
<tr><td width="80" align="right" nowrap><b>Subject:</b></td><td><b>{subject}</b></td></tr>
<tr><td align="right" nowrap><b>From:</b></td><td>{from}</td></tr>
<tr><td align="right" nowrap><b>To:</b></td><td>{to}</td></tr>
<tr><td align="right" nowrap><b>Date:</b></td><td>{date}</td></tr></table>
<table width="100%" cellpadding="10" cellspacing="0" border="0"><tr><td class=msgbody>{body}</td></tr></table>"##,
        folder_label = html_escape(&msg.folder),
        uid = msg.uid,
        subject = html_escape(&msg.subject),
        from = html_escape(&msg.from),
        to = html_escape(&msg.to),
        date = html_escape(&msg.date_rfc2822),
        body = html_escape(&msg.body_text).replace("\r\n", "\n").replace('\n', "<br>"),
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
    fn shell_carries_the_mail_beta_chrome() {
        let b = body(&shell("http://mail.yahoo.com", &acc(), "s", "<p>inner</p>"));
        assert!(b.contains("04_maillogo.gif"), "wordmark missing");
        assert!(b.contains("Welcome, ionut.chitu@yahoo.com"), "greeting missing");
        for f in ["Inbox", "Drafts", "Sent", "Spam", "Trash"] {
            assert!(b.contains(f), "folder {f} missing from the rail");
        }
        assert!(b.contains("Contacts") && b.contains("Calendar") && b.contains("Notepad"), "utility rail missing");
        assert!(b.contains("Search the Web"), "web search box missing");
        assert!(b.contains("Copyright &copy; 2004 Yahoo! Inc."), "era footer missing");
        assert!(b.contains("<p>inner</p>"), "body not embedded");
    }

    #[test]
    fn compose_and_read_use_the_new_shell_and_mail_actions() {
        let c = body(&compose("http://mail.yahoo.com", &acc(), "s", "a@example.test", "<subject>", "<body>", Some("Missing recipient")));
        assert!(c.contains("04_maillogo.gif") && c.contains("class=tabhere"));
        assert!(c.contains("action=\"http://mail.yahoo.com/send\"") && c.contains("name=\"body\""));
        assert!(c.contains("&lt;subject&gt;") && c.contains("&lt;body&gt;") && c.contains("Missing recipient"));
        let mut m = msg(42, "INBOX", true, "<subject>");
        m.body_text = "<script>bad</script>\r\nSecond line".into();
        let r = body(&read("http://mail.yahoo.com", &acc(), "s", &m, "/compose?sid=s&amp;to=a"));
        assert!(r.contains("04_maillogo.gif") && r.contains("Read Message"));
        assert!(r.contains("folder=INBOX&amp;show=old"));
        assert!(r.contains("uid=42") && r.contains("/compose?sid=s&amp;to=a"));
        assert!(r.contains("&lt;script&gt;bad&lt;/script&gt;<br>Second line"));
    }
    #[test]
    fn mailbox_tab_and_list_match_the_folder() {
        let b = body(&mailbox(
            "http://mail.yahoo.com",
            &acc(),
            "s1",
            "Sent",
            &[msg(7, "Sent", true, "so"), msg(8, "Sent", true, "test")],
            "old",
            None,
        ));
        assert!(b.contains("tabhere"), "current tab not marked");
        assert!(b.contains(">To</td>"), "sent folder should list recipients");
        assert!(b.contains("read?sid=s1&amp;uid=7"), "read link missing");
        assert!(b.contains("2 of 2"), "count missing: {b}");
        assert!(
            b.contains("2 messages</span>"),
            "tab should carry the folder total: {b}"
        );
        assert!(
            !b.contains("unread)"),
            "a folder of read mail must not claim unread mail"
        );
        assert!(!b.contains("login.yahoo.com"), "must not point at the real host");
    }

    #[test]
    fn the_unread_count_is_called_out_on_the_inbox_tab() {
        let b = body(&mailbox(
            "http://mail.yahoo.com",
            &acc(),
            "s",
            "INBOX",
            &[
                msg(1, "INBOX", false, "News for Neowin"),
                msg(2, "INBOX", false, "Billing statement"),
                msg(3, "INBOX", true, "Older note"),
            ],
            "new",
            None,
        ));
        assert!(b.contains("3 messages (2 unread)"), "tab count wrong: {b}");
    }

    #[test]
    fn unread_rows_are_highlighted() {
        let b = body(&mailbox(
            "http://mail.yahoo.com",
            &acc(),
            "s",
            "INBOX",
            &[msg(1, "INBOX", false, "News for Neowin")],
            "new",
            None,
        ));
        assert!(b.contains("rw unread"), "unread highlight missing");
        assert!(b.contains("News for Neowin"), "subject missing");
        assert!(b.contains("action=\"http://mail.yahoo.com/delete-selected\""), "delete posts elsewhere");
    }
}
