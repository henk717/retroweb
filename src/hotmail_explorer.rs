//! Older-client Hotmail view using MSN Explorer mail.mar graphics.
//! The original Explorer pages depended on proprietary COM behaviors; the markup
//! here uses ordinary links and forms backed by RetroWeb's real local MailStore.
use super::{build_flash_banner, html_escape, HttpResponse, MailAccount, MailMessage};

const A: &str = "/__retroweb__/asset";

fn folder_label(folder: &str) -> &str {
    if folder.eq_ignore_ascii_case("INBOX") { "Inbox" }
    else if folder.eq_ignore_ascii_case("Sent") { "Sent Messages" }
    else if folder.eq_ignore_ascii_case("Drafts") { "Drafts" }
    else if folder.eq_ignore_ascii_case("Trash") { "Trash Can" }
    else if folder.eq_ignore_ascii_case("Junk") { "Junk Mail" }
    else { folder }
}

// The 26px shared join ends three pixels below the flat tab edge. The original
// 13px corner carries the slope up to the edge and must follow every join.
fn tab(base: &str, sid: &str, name: &str, url: &str, active: bool, write: bool) -> String {
    let state = if active { "on" } else { "off" };
    let corner = format!(r#"<td width="13" height="40" valign="bottom" background="{A}/hm03_tab_corner_{state}.gif"><img src="{A}/hm03_tab_corner_{state}.gif" width="13" height="40" border="0" alt="" style="display:block"></td>"#);
    let icon = if write { format!(r#"<img src="{A}/hm03_tab_write_{state}.gif" width="22" height="22" border="0" align="absmiddle" alt=""> "#) } else { String::new() };
    format!(r#"{corner}<td height="40" nowrap valign="middle" background="{A}/hm03_tab_tile_{state}.gif" style="padding:0 4px 0 3px"><a class="tab" href="{base}/{url}?sid={sid}">{icon}{name}</a></td>"#)
}

pub(super) fn shell(base: &str, acc: &MailAccount, sid: &str, folder: &str, title: &str, inner: &str, compose: bool) -> HttpResponse {
    let mut folders = String::new();
    for (key, label) in [("INBOX","Inbox"),("Sent","Sent Messages"),("Drafts","Drafts"),("Junk","Junk Mail"),("Trash","Trash Can")] {
        let active = folder.eq_ignore_ascii_case(key);
        let color = if active { "#BED8EE" } else { "#F0F5FA" };
        let icon = if active { "on" } else { "off" };
        folders.push_str(&format!(r#"<tr bgcolor="{color}"><td nowrap height="23"><a href="{base}/inbox?sid={sid}&amp;folder={key}"><img src="{A}/hm03_folder_online_{icon}.gif" width="25" height="22" border="0" align="absmiddle" alt=""> {label}</a></td></tr>"#));
    }
    let tabs = format!(r#"{}<td width="26" height="40"><img src="{A}/hm03_tab_r_{}.gif" width="26" height="40" border="0" alt="" style="display:block"></td>{}<td width="26" height="40"><img src="{A}/hm03_tab_r_{}.gif" width="26" height="40" border="0" alt="" style="display:block"></td>"#, tab(base,sid,"My E-mail","inbox",!compose,false), if compose {"off-on"} else {"on-off"}, tab(base,sid,"Write E-mail","compose",compose,true), if compose {"on"} else {"off"});
    let banner_state = if compose { "off" } else { "on" };
    let email = html_escape(&acc.email);
    let title = html_escape(title);
    let body = format!(r##"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 4.01 Transitional//EN">
<html><head><meta http-equiv="Content-Type" content="text/html; charset=utf-8"><title>{title} - MSN Hotmail</title>
<style type="text/css">
html,body {{height:100%;margin:0;padding:0}} body,table,td,th,input,textarea {{font-family:Verdana,Arial,sans-serif;font-size:8pt}} a {{color:#003366}} a:hover {{text-decoration:underline}} .top a {{color:#fff;text-decoration:none}} .tab {{font-size:9pt;font-weight:bold;color:#000;text-decoration:none}} .folders a {{color:#103c63;text-decoration:none}} .folderhead {{background:#5f9fd4;color:white;font-weight:bold;padding:4px}} .bar {{background:#93bee2;border:1px solid #7195b1}} .bar input,.bar button {{font:8pt Verdana,Arial}} .list th {{background:#5f9fd4;color:white;text-align:left;padding:3px 4px;border-right:1px solid #b8d4ec}} .list td {{padding:2px 4px;border-bottom:1px solid #fff}} .list a {{color:#001d55;text-decoration:none}} .list a:hover {{text-decoration:underline}} .meta {{color:#465263}}
</style></head><body bgcolor="#ffffff" text="#000000" topmargin="0" leftmargin="0" marginwidth="0" marginheight="0">
<table width="100%" height="100%" cellspacing="0" cellpadding="0" border="0"><tr height="1%"><td>
<table class="top" width="100%" cellspacing="0" cellpadding="3" border="0" bgcolor="#215a84"><tr><td><a href="http://www.msn.com/">MSN Home</a> &nbsp;|&nbsp; <a href="{base}/inbox?sid={sid}">Hotmail</a> &nbsp;|&nbsp; <a href="{base}/setup?sid={sid}">Mail Setup</a></td><td align="right" nowrap><font color="#ffffff">{email} &nbsp;|&nbsp; <a href="{base}/logout?sid={sid}">Sign Out</a></font></td></tr></table>
<table width="100%" border="0" cellspacing="0" cellpadding="0"><tr><td width="165" height="69" valign="bottom" nowrap><a href="{base}/inbox?sid={sid}"><img src="{A}/hm03_ban_tl.gif" width="127" height="69" border="0" alt="MSN Hotmail" style="display:block"></a></td><td colspan="7" align="right" valign="middle"><font color="#336699"><b>{email}</b></font>&nbsp;&nbsp;</td></tr><tr valign="bottom"><td width="165" height="40"><img src="{A}/hm03_ban_l_{banner_state}.gif" width="165" height="40" border="0" alt="" style="display:block"></td>{tabs}<td width="100%" height="40" background="{A}/hm03_tab_rb.gif">&nbsp;</td></tr></table>
</td></tr><tr height="99%" valign="top"><td>
<table width="100%" height="100%" border="0" cellspacing="0" cellpadding="0"><tr valign="top"><td width="158" bgcolor="#F0F5FA" style="border-right:1px solid #a4c1dc"><table class="folders" width="158" border="0" cellspacing="0" cellpadding="0"><tr><td class="folderhead">Folders</td></tr><tr><td height="7"></td></tr>{folders}<tr><td height="12"></td></tr><tr><td style="padding:4px 7px"><a href="{base}/setup?sid={sid}">POP3 / IMAP Setup</a></td></tr></table></td><td bgcolor="#ffffff" style="padding:0 4px 4px 4px">{inner}</td></tr></table>
</td></tr></table></body></html>"##);
    HttpResponse::ok("text/html; charset=utf-8", body, "emulated-webmail")
}

pub(super) fn mailbox(base: &str, acc: &MailAccount, sid: &str, folder: &str, msgs: &[MailMessage], flash: Option<&str>) -> HttpResponse {
    let name = html_escape(folder_label(folder));
    let folder_param = super::percent_encode_param(folder);
    let folder_field = html_escape(folder);
    let unread = msgs.iter().filter(|m| !m.seen).count();
    let peer_col = if folder.eq_ignore_ascii_case("Sent") { "To" } else { "From" };
    let mut rows = String::new();
    for m in msgs {
        let peer = if folder.eq_ignore_ascii_case("Sent") { &m.to } else { &m.from };
        let bg = if m.seen { "#E2EBF6" } else { "#F3F7FD" };
        let sbg = if m.seen { "#EBF1F9" } else { "#F7F9FE" };
        let icon = if m.seen { format!("<img src=\"{A}/msn9_message.gif\" width=\"28\" height=\"18\" alt=\"Read\" border=\"0\">") } else { format!("<img src=\"{A}/hm03_newmsg_unmarked.gif\" width=\"27\" height=\"20\" alt=\"Unread\" border=\"0\">") };
        let (b,be) = if m.seen {("","")} else {("<b>","</b>")};
        let size = (m.raw_rfc822.len().max(1)+1023)/1024;
        rows.push_str(&format!(r#"<tr bgcolor="{bg}"><td width="27" style="padding:0">{icon}</td><td width="22"><input type="checkbox" name="select_{}" value="1" title="Select message"></td><td width="25%"><a href="{base}/read?sid={sid}&amp;uid={}">{b}{}{be}</a></td><td bgcolor="{sbg}"><a href="{base}/read?sid={sid}&amp;uid={}">{b}{}{be}</a></td><td nowrap>{}</td><td align="right" nowrap>{size} KB</td></tr>"#,m.uid,m.uid,html_escape(peer),m.uid,html_escape(&m.subject),html_escape(&m.date_short)));
    }
    if rows.is_empty() { rows = format!("<tr bgcolor=\"#F3F7FD\"><td colspan=\"6\" style=\"padding:10px\">You have no messages in <b>{name}</b>.</td></tr>"); }
    let flash = build_flash_banner(flash,None);
    let count = msgs.len();
    let inner = format!(r#"<form action="{base}/delete-selected" method="POST"><input type="hidden" name="sid" value="{sid}"><input type="hidden" name="folder" value="{folder_field}">
<table class="bar" width="100%" border="0" cellspacing="0" cellpadding="4"><tr><td><b>{name}</b> &nbsp; <span class="meta">({count} messages, {unread} unread)</span></td><td align="right"><a href="{base}/inbox?sid={sid}&amp;folder={folder_param}">Check Mail</a></td></tr><tr><td colspan="2"><a href="{base}/compose?sid={sid}"><b>Write E-mail</b></a> &nbsp; <input type="submit" name="op" value="Delete"> &nbsp; <input type="submit" name="op" value="Junk"> &nbsp; <input type="submit" name="op" value="Mark as Unread"> &nbsp; <select name="target" title="Put selected messages in folder"><option value="INBOX">Inbox</option><option value="Sent">Sent Messages</option><option value="Drafts">Drafts</option><option value="Junk">Junk Mail</option><option value="Trash">Trash Can</option></select> <input type="submit" name="op" value="Move"></td></tr></table>
{flash}<table class="list" width="100%" border="0" cellspacing="0" cellpadding="0"><tr><th width="27" background="{A}/hm03_head_grad_left.gif">&nbsp;</th><th width="22">&nbsp;</th><th width="25%">{peer_col}</th><th>Subject</th><th width="85">Date <img src="{A}/hm03_sort_dn_on.gif" width="7" height="15" border="0" align="absmiddle" alt=""></th><th width="55">Size</th></tr>{rows}</table><table class="bar" width="100%" border="0" cellspacing="0" cellpadding="3"><tr><td>{count} message(s), {unread} unread</td><td align="right">Page 1 of 1</td></tr></table></form>"#);
    shell(base, acc, sid, folder, &name, &inner, false)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn compose(base:&str, acc:&MailAccount,sid:&str,to:&str,subject:&str,body:&str,err:Option<&str>) -> HttpResponse {
    let flash=build_flash_banner(None,err);
    let inner=format!(r##"<form method="POST" action="{base}/send"><input type="hidden" name="sid" value="{sid}"><table class="bar" width="100%" cellspacing="0" cellpadding="5"><tr><td><b>Write E-mail</b></td></tr><tr><td><input type="submit" value="Send"> &nbsp; <a href="{base}/inbox?sid={sid}">Cancel</a></td></tr></table>{flash}<table width="100%" border="0" cellpadding="5" cellspacing="0" bgcolor="#EEF3F9"><tr><td width="70" align="right"><b>From:</b></td><td>{}</td></tr><tr><td align="right"><b>To:</b></td><td><input type="text" name="to" size="55" value="{}"></td></tr><tr><td align="right"><b>Subject:</b></td><td><input type="text" name="subject" size="55" value="{}"></td></tr><tr><td colspan="2"><textarea name="body" rows="18" cols="70" wrap="virtual" style="width:98%">{}</textarea></td></tr></table></form>"##,html_escape(&acc.email),html_escape(to),html_escape(subject),html_escape(body));
    shell(base,acc,sid,"","Write E-mail",&inner,true)
}

pub(super) fn read(base:&str,acc:&MailAccount,sid:&str,msg:&MailMessage,reply:&str)->HttpResponse {
    let folder=super::percent_encode_param(&msg.folder);
    let inner=format!(r##"<table class="bar" width="100%" border="0" cellspacing="0" cellpadding="5"><tr><td><b>Read E-mail</b></td><td align="right"><a href="{base}/inbox?sid={sid}&amp;folder={folder}">Close</a></td></tr><tr><td colspan="2"><a href="{reply}"><b>Reply</b></a> &nbsp;|&nbsp; <a href="{base}/delete?sid={sid}&amp;uid={}&amp;folder={folder}">Delete</a></td></tr></table><table width="100%" cellspacing="0" cellpadding="5" border="0" bgcolor="#EEF3F9"><tr><td width="75"><b>From:</b></td><td>{}</td></tr><tr><td><b>To:</b></td><td>{}</td></tr><tr><td><b>Date:</b></td><td>{}</td></tr><tr><td><b>Subject:</b></td><td><b>{}</b></td></tr></table><div style="padding:10px;border:1px solid #c3d4e7"><pre style="font:10pt Courier New,Courier,monospace">{}</pre></div>"##,msg.uid,html_escape(&msg.from),html_escape(&msg.to),html_escape(&msg.date_rfc2822),html_escape(&msg.subject),html_escape(&msg.body_text));
    shell(base,acc,sid,&msg.folder,"Read E-mail",&inner,false)
}
