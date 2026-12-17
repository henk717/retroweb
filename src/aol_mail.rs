//! AOL Mail on the Web, based on the 1999 archived AOL Mail screenshot.
//! Message operations are the existing local MailStore, never the real AOL.
use super::{build_flash_banner, percent_encode_param};
use crate::http_wire::{html_escape, HttpResponse};
use crate::mail_server::{MailAccount, MailMessage};
const A:&str="/__retroweb__/asset";

pub(super) fn shell(base:&str,acc:&MailAccount,sid:&str,inner:&str)->HttpResponse {
    let name=html_escape(&acc.email);
    let html=format!(r##"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 3.2 Final//EN"><html><head><title>AOL Mail on the Web</title></head>
<body bgcolor="#FFFFFF" text="#000000" link="#0000CC" vlink="#660066" topmargin="4" leftmargin="6"><table width="100%" border="0" cellpadding="2" cellspacing="0"><tr valign="middle"><td><a href="{base}/inbox?sid={sid}"><img src="{A}/aol99_mailwordmark.gif" width="187" height="37" border="0" alt="AOL Mail"></a></td><td align="right" nowrap><a href="{base}/compose?sid={sid}"><img src="{A}/aol99_mailwrite.gif" width="36" height="42" border="0" alt="Write"></a> &nbsp; <a href="{base}/logout?sid={sid}"><img src="{A}/aol99_mailexit.gif" width="54" height="42" border="0" alt="Exit AOL Mail"></a></td></tr></table><hr size="1" noshade><font face="Arial,Helvetica" size="1">Welcome, {name}!</font><br>{inner}<hr size="1"><font face="Arial,Helvetica" size="1"><a href="{base}/setup?sid={sid}">Mail Setup</a> | <a href="{base}/inbox?sid={sid}&amp;folder=Trash">Recently Deleted Mail</a> | <a href="{base}/inbox?sid={sid}&amp;folder=Drafts">Drafts</a> | <a href="{base}/logout?sid={sid}">Exit AOL Mail</a></font></body></html>"##);
    HttpResponse::ok("text/html; charset=utf-8",html.into_bytes(),"emulated-webmail")
}

pub(super) fn mailbox(base:&str,acc:&MailAccount,sid:&str,folder:&str,msgs:&[MailMessage],view:&str,flash:Option<&str>)->HttpResponse {
    let is_inbox=folder.eq_ignore_ascii_case("INBOX");
    let displayed:Vec<&MailMessage>=msgs.iter().filter(|m|!is_inbox || (view=="old" && m.seen) || (view!="old" && !m.seen)).collect();
    let mut rows=String::new();
    for m in &displayed {
        let peer=if folder.eq_ignore_ascii_case("Sent") { &m.to } else { &m.from };
        rows.push_str(&format!(r#"<tr><td><input type="checkbox" name="select_{}" value="1"></td><td><img src="/__retroweb__/icon/mail_{}.gif" width="16" height="16" border="0" alt="Mail"></td><td nowrap>{}</td><td>{}</td><td><a href="{base}/read?sid={sid}&amp;uid={}">{}</a></td></tr>"#,m.uid,if m.seen {"read"} else {"unread"},html_escape(&m.date_short),html_escape(peer),m.uid,html_escape(&m.subject)));
    }
    if rows.is_empty() { rows.push_str("<tr><td colspan=\"5\"><i>No messages in this folder.</i></td></tr>"); }
    let folder_q=percent_encode_param(folder);let folder_field=html_escape(folder);
    let label=if folder.eq_ignore_ascii_case("Sent") {"Sent Mail"} else if !is_inbox {folder} else if view=="old" {"Old Mail"} else {"New Mail"};
    let n=msgs.iter().filter(|m|!m.seen).count();
    let flash=build_flash_banner(flash,None);
    let count = if is_inbox { format!("You have {n} new message(s).") } else { String::new() };
    let inner=format!(r##"<font face="Arial,Helvetica" size="1">{count}</font><br><br><table border="0" cellspacing="1" cellpadding="4"><tr><td bgcolor="#006699"><a href="{base}/inbox?sid={sid}&amp;folder=INBOX&amp;show=new"><font face="Arial" size="1" color="#FFFFFF"><b>New Mail</b></font></a></td><td bgcolor="#003366"><a href="{base}/inbox?sid={sid}&amp;folder=INBOX&amp;show=old"><font face="Arial" size="1" color="#FFFFFF"><b>Old Mail</b></font></a></td><td bgcolor="#003366"><a href="{base}/inbox?sid={sid}&amp;folder=Sent"><font face="Arial" size="1" color="#FFFFFF"><b>Sent Mail</b></font></a></td></tr></table>{flash}<form method="POST" action="{base}/delete-selected"><input type="hidden" name="sid" value="{sid}"><input type="hidden" name="folder" value="{folder_field}"><input type="hidden" name="show" value="{}"><table width="100%" border="1" bordercolor="#003366" cellspacing="0" cellpadding="2"><tr><td colspan="5"><font face="Arial,Helvetica" size="2"><b>{}</b></font></td></tr><tr bgcolor="#E5EFF5"><td colspan="2"><font face="Arial" size="1">Select</font></td><td><font face="Arial" size="1">Date</font></td><td><font face="Arial" size="1">Sender</font></td><td><font face="Arial" size="1">Subject (Click to Read Message)</font></td></tr>{rows}</table><input type="submit" name="op" value="Delete"> &nbsp; <a href="{base}/inbox?sid={sid}&amp;folder={folder_q}&amp;show={}">Check Mail</a></form>"##,html_escape(view),html_escape(label),html_escape(view));
    shell(base,acc,sid,&inner)
}
