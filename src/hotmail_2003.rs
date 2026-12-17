//! Screenshot-inspired MSN Hotmail web mailbox for XP-and-newer clients.
//! This recreates the website shown inside Explorer, not Explorer's mail.mar UI.
//! Only implemented actions are links or controls; the data is the local MailStore.
use super::{build_flash_banner, html_escape, HttpResponse, MailAccount, MailMessage};
const A: &str = "/__retroweb__/asset";

fn folder_label(folder: &str) -> &str {
    if folder.eq_ignore_ascii_case("INBOX") { "Inbox" }
    else if folder.eq_ignore_ascii_case("Sent") { "Sent Messages" }
    else if folder.eq_ignore_ascii_case("Drafts") { "Drafts" }
    else if folder.eq_ignore_ascii_case("Trash") { "Trash Can" }
    else if folder.eq_ignore_ascii_case("Junk") { "Junk E-mail" }
    else { folder }
}

#[allow(clippy::too_many_arguments)]
fn page(base:&str, acc:&MailAccount, sid:&str, folder:&str, title:&str, toolbar:&str, inner:&str, form_start:&str, form_end:&str)->HttpResponse {
    let mut folders=String::new();
    for (key,label) in [("INBOX","Inbox"),("Junk","Junk E-mail"),("Drafts","Drafts"),("Sent","Sent Messages"),("Trash","Trash Can")] {
        let active=folder.eq_ignore_ascii_case(key);
        let bold=if active {"<b>"}else{""}; let end=if active {"</b>"}else{""};
        let icon=if active {"yellow"}else{"white"};
        folders.push_str(&format!(r#"<tr><td height="22" nowrap><a href="{base}/inbox?sid={sid}&amp;folder={key}"><img src="{A}/msn9_folder_{icon}.gif" width="19" height="18" align="absmiddle" border="0" alt=""> {bold}{label}{end}</a></td></tr>"#));
    }
    let email=html_escape(&acc.email); let title=html_escape(title);
    let html=format!(r##"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 4.01 Transitional//EN">
<html><head><meta http-equiv="Content-Type" content="text/html; charset=utf-8"><title>{title} - MSN Hotmail</title>
<style type="text/css">
html,body {{height:100%;margin:0;padding:0}} body,table,td,th,input,textarea {{font-family:Verdana,Arial,sans-serif;font-size:8pt}} a {{color:#003366}} a:hover {{text-decoration:underline}} .top a,.identity a {{color:#fff;text-decoration:none}} .folder a {{color:#003399;text-decoration:none}} .folder a:hover {{text-decoration:underline}} .tools a {{color:#003366;text-decoration:none}} .tools a:hover {{text-decoration:underline}} .tools input {{font:8pt Verdana,Arial}} .tools input.toolbutton {{border:0;background:transparent;color:#003366;padding:0;cursor:hand}} .tools select {{font:8pt Verdana,Arial}} .list th {{background:#dbeaf4 url('{A}/msn9_listhead.gif') repeat-x;color:#034b82;font-weight:normal;text-align:left;padding:3px;border-right:1px solid white}} .list td {{padding:3px;border-bottom:1px solid #dce9f1}} .list a {{color:#003366;text-decoration:none}} .list a:hover {{text-decoration:underline}} form {{margin:0;padding:0}}
</style></head><body bgcolor="#ffffff" topmargin="0" leftmargin="0" marginwidth="0" marginheight="0">
{form_start}<table width="100%" height="100%" border="0" cellspacing="0" cellpadding="0"><tr height="1%"><td>
<table class="top" width="100%" bgcolor="#255d8b" cellspacing="0" cellpadding="3" border="0"><tr><td><a href="http://www.msn.com/">MSN Home</a> &nbsp;|&nbsp; <a href="{base}/inbox?sid={sid}">Hotmail</a> &nbsp;|&nbsp; <a href="{base}/setup?sid={sid}">Mail Setup</a></td><td align="right" nowrap><font color="#ffffff">{email} &nbsp;|&nbsp; <a href="{base}/logout?sid={sid}">Sign Out</a></font></td></tr></table>
<table class="hot03header" width="100%" border="0" cellspacing="0" cellpadding="0" bgcolor="#275d8d"><tr valign="bottom"><td width="240" height="56" nowrap><a href="{base}/inbox?sid={sid}"><img src="{A}/msn_2003_logo.gif" width="84" height="36" border="0" align="absmiddle" alt="MSN"></a><font face="Arial" size="5" color="#ffffff"> Hotmail</font></td><td>&nbsp;</td><td align="right" valign="bottom" nowrap><a href="{base}/setup?sid={sid}"><font color="#ffffff">Mail Setup</font></a>&nbsp;&nbsp;</td></tr></table>
<table class="identity" width="100%" cellspacing="0" cellpadding="3" border="0" bgcolor="#4e95c6"><tr><td><font color="#ffffff">{email}</font></td><td align="right"><a href="{base}/logout?sid={sid}">Sign Out</a></td></tr></table>
<table class="tools" width="100%" cellspacing="0" cellpadding="4" border="0" bgcolor="#c5dff1" style="border-top:1px solid #fff;border-bottom:1px solid #80a8c3"><tr><td>{toolbar}</td></tr></table>
</td></tr><tr height="99%" valign="top"><td>
<table width="100%" height="100%" cellspacing="0" cellpadding="0" border="0"><tr valign="top"><td width="155" bgcolor="#d8eafc" style="border-right:1px solid #abc4d5"><table class="folder" width="155" border="0" cellspacing="0" cellpadding="2"><tr><td height="26" align="right"><a href="{base}/inbox?sid={sid}">&laquo;</a> &nbsp;</td></tr><tr><td><b>Folders</b></td></tr>{folders}<tr><td height="12"></td></tr><tr><td><a href="{base}/setup?sid={sid}">POP3 / IMAP Setup</a></td></tr></table></td><td bgcolor="#ffffff" valign="top">{inner}</td></tr></table>
</td></tr></table>{form_end}</body></html>"##);
    HttpResponse::ok("text/html; charset=utf-8",html,"emulated-webmail")
}

pub(super) fn shell(base:&str,acc:&MailAccount,sid:&str,folder:&str,title:&str,inner:&str,_compose:bool)->HttpResponse {
    let toolbar=format!("<a href=\"{base}/compose?sid={sid}\">&#9993; New</a> &nbsp;|&nbsp; <a href=\"{base}/inbox?sid={sid}\">Inbox</a>");
    page(base,acc,sid,folder,title,&toolbar,inner,"","")
}

pub(super) fn mailbox(base:&str,acc:&MailAccount,sid:&str,folder:&str,msgs:&[MailMessage],flash:Option<&str>,unread_only:bool)->HttpResponse {
    let folder_encoded=super::percent_encode_param(folder); let folder_field=html_escape(folder); let name=html_escape(folder_label(folder));
    let unread=msgs.iter().filter(|m|!m.seen).count();let count=msgs.len();let peer_col=if folder.eq_ignore_ascii_case("Sent"){"To"}else{"From"};
    let form=format!("<form method=\"POST\" action=\"{base}/delete-selected\"><input type=\"hidden\" name=\"sid\" value=\"{sid}\"><input type=\"hidden\" name=\"folder\" value=\"{folder_field}\">");
    let toolbar=format!(r#"<a href="{base}/compose?sid={sid}"><img src="{A}/msn9_new.gif" width="16" height="16" border="0" align="absmiddle" alt=""> New</a> &nbsp;|&nbsp; <img src="{A}/msn9_delete.gif" width="16" height="16" align="absmiddle" alt=""><input class="toolbutton" type="submit" name="op" value="Delete"> &nbsp;|&nbsp; <img src="{A}/msn9_junk.gif" width="16" height="16" align="absmiddle" alt=""><input class="toolbutton" type="submit" name="op" value="Junk"> &nbsp;|&nbsp; <input class="toolbutton" type="submit" name="op" value="Mark as Unread"> &nbsp;|&nbsp; <select name="target" title="Move selected messages to"><option value="INBOX">Inbox</option><option value="Junk">Junk E-mail</option><option value="Drafts">Drafts</option><option value="Sent">Sent Messages</option><option value="Trash">Trash Can</option></select> <input class="toolbutton" type="submit" name="op" value="Move"> &nbsp;|&nbsp; <a href="{base}/inbox?sid={sid}&amp;folder={folder_encoded}">Check Mail</a>"#);
    let mut rows=String::new();
    for m in msgs.iter().filter(|m| !unread_only || !m.seen) {
        let peer=if folder.eq_ignore_ascii_case("Sent"){&m.to}else{&m.from};
        let bg=if m.seen {"#ffffff"}else{"#fff9dc"}; let (b,e)=if m.seen{("","")}else{("<b>","</b>")};
        let icon=if m.seen {"msn9_read"}else{"msn9_unread"};let size=(m.raw_rfc822.len().max(1)+1023)/1024;
        rows.push_str(&format!(r#"<tr bgcolor="{bg}"><td width="21" align="center"><img src="{A}/{icon}.gif" width="16" height="16" border="0" alt="{}"></td><td width="20"><input type="checkbox" name="select_{}" value="1" title="Select message"></td><td width="26%"><a href="{base}/read?sid={sid}&amp;uid={}">{b}{}{e}</a></td><td><a href="{base}/read?sid={sid}&amp;uid={}">{b}{}{e}</a></td><td width="90" nowrap>{}</td><td width="48" align="right" nowrap>{size} KB</td></tr>"#,if m.seen{"Read"}else{"Unread"},m.uid,m.uid,html_escape(peer),m.uid,html_escape(&m.subject),html_escape(&m.date_short)));
    }
    if rows.is_empty(){let what=if unread_only {"unread messages"} else {"messages"}; rows=format!("<tr><td colspan=\"6\" style=\"padding:10px\">There are no {what} in <b>{name}</b>.</td></tr>");}
    let flash=build_flash_banner(flash,None);
    let all_selected=if unread_only {""} else {" selected"}; let unread_selected=if unread_only {" selected"} else {""};
    let filter=format!(r#"<b>Show me mail:</b> <select title="Filter displayed messages" onchange="if(this.value) window.location.href=this.value"><option value="{base}/inbox?sid={sid}&amp;folder={folder_encoded}&amp;show=all"{all_selected}>Everyone</option><option value="{base}/inbox?sid={sid}&amp;folder={folder_encoded}&amp;show=unread"{unread_selected}>Unread messages</option></select><noscript> <a href="{base}/inbox?sid={sid}&amp;folder={folder_encoded}&amp;show=all">Everyone</a> | <a href="{base}/inbox?sid={sid}&amp;folder={folder_encoded}&amp;show=unread">Unread</a></noscript>"#);
    let shown=if unread_only {unread} else {count};
    let inner=format!(r##"<table width="100%" cellspacing="0" cellpadding="4" border="0" bgcolor="#eef5fa"><tr><td><b>{name}</b> &nbsp; <small>({count} messages, {unread} unread)</small></td><td align="right">{filter}</td></tr></table>{flash}<table class="list" width="100%" cellspacing="0" cellpadding="0" border="0"><tr><th width="21">&nbsp;</th><th width="20">&nbsp;</th><th width="26%">{peer_col}</th><th>Subject</th><th width="90">Date</th><th width="48">Size</th></tr>{rows}</table><table width="100%" cellspacing="0" cellpadding="4" border="0" bgcolor="#eef5fa"><tr><td>{shown} message(s) shown, {unread} unread</td></tr></table>"##);
    page(base,acc,sid,folder,&name,&toolbar,&inner,&form,"</form>")
}

#[allow(clippy::too_many_arguments)]
pub(super) fn compose(base:&str,acc:&MailAccount,sid:&str,to:&str,subject:&str,body:&str,err:Option<&str>)->HttpResponse {
    let form=format!("<form method=\"POST\" action=\"{base}/send\"><input type=\"hidden\" name=\"sid\" value=\"{sid}\">");
    let toolbar=format!("<input type=\"submit\" value=\"Send\"> &nbsp;|&nbsp; <a href=\"{base}/inbox?sid={sid}\">Cancel</a>");let flash=build_flash_banner(None,err);
    let inner=format!(r##"{flash}<table width="100%" cellpadding="5" cellspacing="0" border="0" bgcolor="#eef5fa"><tr><td colspan="2"><b>New Message</b></td></tr><tr><td width="80" align="right"><b>From:</b></td><td>{}</td></tr><tr><td align="right"><b>To:</b></td><td><input type="text" name="to" size="55" value="{}"></td></tr><tr><td align="right"><b>Subject:</b></td><td><input type="text" name="subject" size="55" value="{}"></td></tr><tr><td colspan="2"><textarea name="body" rows="18" cols="70" wrap="virtual" style="width:98%">{}</textarea></td></tr></table>"##,html_escape(&acc.email),html_escape(to),html_escape(subject),html_escape(body));
    page(base,acc,sid,"","New Message",&toolbar,&inner,&form,"</form>")
}

pub(super) fn read(base:&str,acc:&MailAccount,sid:&str,msg:&MailMessage,reply:&str)->HttpResponse {
    let folder=super::percent_encode_param(&msg.folder);
    let toolbar=format!("<a href=\"{reply}\"><b>Reply</b></a> &nbsp;|&nbsp; <a href=\"{base}/delete?sid={sid}&amp;uid={}&amp;folder={folder}\">Delete</a> &nbsp;|&nbsp; <a href=\"{base}/inbox?sid={sid}&amp;folder={folder}\">Back to folder</a>",msg.uid);
    let inner=format!(r##"<table width="100%" cellspacing="0" cellpadding="5" border="0" bgcolor="#eef5fa"><tr><td width="80"><b>From:</b></td><td>{}</td></tr><tr><td><b>To:</b></td><td>{}</td></tr><tr><td><b>Date:</b></td><td>{}</td></tr><tr><td><b>Subject:</b></td><td><b>{}</b></td></tr></table><div style="padding:10px;border:1px solid #c4d9e7"><pre style="font:10pt Courier New,Courier,monospace">{}</pre></div>"##,html_escape(&msg.from),html_escape(&msg.to),html_escape(&msg.date_rfc2822),html_escape(&msg.subject),html_escape(&msg.body_text));
    page(base,acc,sid,&msg.folder,"Read Message",&toolbar,&inner,"","")
}
