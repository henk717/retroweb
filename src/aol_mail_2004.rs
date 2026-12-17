//! Late-2004 AOL Mail beta-inspired layout. CNET's Dec 22 2004 description
//! describes an Outlook-like folder column and message list. This is a
//! functional approximation, not a recovered authenticated screen capture.
use super::{build_flash_banner,percent_encode_param};
use crate::http_wire::{html_escape,HttpResponse};
use crate::mail_server::{MailAccount,MailMessage};

pub(super) fn shell(base:&str,acc:&MailAccount,sid:&str,inner:&str)->HttpResponse {
 let email=html_escape(&acc.email);
 let html=format!(r##"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 4.01 Transitional//EN"><html><head><title>AOL Mail on the Web</title><meta http-equiv="Content-Type" content="text/html; charset=utf-8"><style type="text/css">body,td,input,textarea,select{{font-family:Arial,Helvetica,sans-serif;font-size:12px}} a{{color:#003d86}} .bar{{background:#dbe9f5;border-bottom:1px solid #a4bad1}} .side{{background:#eaf3fa;border-right:1px solid #a8c1d6}} .side a{{line-height:23px}} .heading{{background:#7da9d0;color:white;font-size:14px;font-weight:bold;padding:5px}} .tool{{background:#e8f1f8;border-bottom:1px solid #aabfd3;padding:7px}} .line{{border-bottom:1px solid #c6d8e5}}</style></head><body bgcolor="#ffffff" topmargin="0" leftmargin="0"><table width="100%" cellpadding="5" cellspacing="0" border="0"><tr class="bar"><td><img src="/__retroweb__/asset/aol04_logo.gif" width="182" height="35" border="0" alt="AOL.COM"> <font size="3" color="#084a82"><b>Mail on the Web</b></font></td><td align="right">Welcome, {email} &nbsp; | &nbsp; <a href="{base}/setup?sid={sid}">Mail Setup</a> &nbsp; | &nbsp; <a href="{base}/logout?sid={sid}">Sign Out</a></td></tr></table><table width="100%" cellpadding="0" cellspacing="0" border="0"><tr valign="top"><td class="side" width="165"><div class="tool"><a href="{base}/compose?sid={sid}"><b>Write Mail</b></a></div><div style="padding:8px"><b>Mail Folders</b><br><a href="{base}/inbox?sid={sid}&amp;folder=INBOX&amp;show=new">New Mail</a><br><a href="{base}/inbox?sid={sid}&amp;folder=INBOX&amp;show=old">Old Mail</a><br><a href="{base}/inbox?sid={sid}&amp;folder=Sent">Sent Mail</a><br><a href="{base}/inbox?sid={sid}&amp;folder=Drafts">Drafts</a><br><a href="{base}/inbox?sid={sid}&amp;folder=Trash">Recently Deleted</a></div></td><td style="padding:10px">{inner}</td></tr></table></body></html>"##);
 HttpResponse::ok("text/html; charset=utf-8",html.into_bytes(),"emulated-webmail")
}
pub(super) fn mailbox(base:&str,acc:&MailAccount,sid:&str,folder:&str,msgs:&[MailMessage],view:&str,flash:Option<&str>)->HttpResponse {
 let is_inbox=folder.eq_ignore_ascii_case("INBOX");
 let shown:Vec<&MailMessage>=msgs.iter().filter(|m|!is_inbox||(view=="old"&&m.seen)||(view!="old"&&!m.seen)).collect();
 let label=if folder.eq_ignore_ascii_case("Sent") {"Sent Mail"} else if is_inbox && view=="old" {"Old Mail"} else if is_inbox {"New Mail"} else if folder.eq_ignore_ascii_case("Trash") {"Recently Deleted"} else {folder};
 let mut rows=String::new();
 for m in &shown { let peer=if folder.eq_ignore_ascii_case("Sent") {&m.to} else {&m.from};
  rows.push_str(&format!(r#"<tr><td class="line"><input type="checkbox" name="select_{}" value="1"></td><td class="line"><img src="/__retroweb__/icon/mail_{}.gif" width="16" height="16" alt="Mail"></td><td class="line">{}</td><td class="line"><a href="{base}/read?sid={sid}&amp;uid={}">{}</a></td><td class="line" nowrap>{}</td></tr>"#,m.uid,if m.seen{"read"}else{"unread"},html_escape(peer),m.uid,html_escape(&m.subject),html_escape(&m.date_short)));
 }
 if shown.is_empty(){rows.push_str("<tr><td colspan=\"5\" style=\"padding:14px\">No messages in this folder.</td></tr>");}
 let flash=build_flash_banner(flash,None);let fq=percent_encode_param(folder);
 let inner=format!(r##"<div class="heading">{}</div>{flash}<form action="{base}/delete-selected" method="POST"><input type="hidden" name="sid" value="{sid}"><input type="hidden" name="folder" value="{}"><input type="hidden" name="show" value="{}"><div class="tool"><a href="{base}/compose?sid={sid}"><b>Write Mail</b></a> &nbsp; | &nbsp; <input type="submit" name="op" value="Delete"> &nbsp; | &nbsp; <a href="{base}/inbox?sid={sid}&amp;folder={fq}&amp;show={}">Check Mail</a></div><table width="100%" cellpadding="4" cellspacing="0"><tr bgcolor="#dbeaf5"><td colspan="2">&nbsp;</td><td><b>{}</b></td><td><b>Subject</b></td><td><b>Date</b></td></tr>{rows}</table></form>"##,html_escape(label),html_escape(folder),html_escape(view),html_escape(view),if folder.eq_ignore_ascii_case("Sent"){"To"}else{"From"});
 shell(base,acc,sid,&inner)
}
