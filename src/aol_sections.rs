//! Offline, script-free excerpts from AOL's July 2004 Wayback captures.
use super::href;
use crate::html_retro::LinkMode;
use crate::http_wire::{html_escape,HttpResponse};

pub(super) fn render(path:&str,mode:LinkMode)->Option<HttpResponse> {
 let (title,source)=match path {
  "/whatis/index.adp" => ("What is AOL?",include_str!("../assets/aol-archive/sections/what.html")),
  "/why_choose_aol.adp" => ("Why Choose AOL?",include_str!("../assets/aol-archive/sections/why.html")),
  "/price_plans/index.adp" => ("Price Plans",include_str!("../assets/aol-archive/sections/price.html")),
  "/help.adp" => ("How Can We Help?",include_str!("../assets/aol-archive/sections/help.html")),
  "/aol_downloads.adp" => ("AOL Downloads",include_str!("../assets/aol-archive/sections/downloads.html")),
  _=>return None,
 };
 let routes=[("HOME","/"),("WHAT","/whatis/index.adp"),("WHY","/why_choose_aol.adp"),("PRICE","/price_plans/index.adp"),("HELP","/help.adp"),("DOWNLOADS","/aol_downloads.adp")];
 let url=|p:&str| html_escape(&href(&format!("http://www.aol.com{p}"),mode));
 let mut body=source.to_string();
 for (key,path) in routes { body=body.replace(&format!("@@{key}@@"),&url(path)); }
 let home=url("/");let logo=url("/assets/aol04_logo.gif");
 let nav=url(match path { "/whatis/index.adp"=>"/assets/aol04_aol_nv_wt_on.gif", "/why_choose_aol.adp"=>"/assets/aol04_aol_nv_wy_on.gif", "/help.adp"=>"/assets/aol04_aol_nv_hw_on.gif", _=>"/assets/aol04_nav.gif" });
 let banner=url(match path { "/whatis/index.adp"=>"/assets/aol04_aol_wht_tx1.gif", "/why_choose_aol.adp"=>"/assets/aol04_aol_why_tx1.gif", "/price_plans/index.adp"=>"/assets/aol04_aol_pr_mn_tx1.gif", "/help.adp"=>"/assets/aol04_aol_hp_mn_tx1.gif", _=>"/assets/aol04_aol_dl_tx1.gif" });
 let html=format!(r##"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 4.01 Transitional//EN"><html><head><meta http-equiv="Content-Type" content="text/html; charset=utf-8"><title>AOL.COM: {title}</title><style type="text/css">body{{font:13px Arial,Helvetica,sans-serif;color:#222}} .body{{padding:12px;background:#f2f8fc;line-height:1.35}} .body div{{margin:8px 0}} .body table{{font:13px Arial;border-collapse:collapse}} .body td{{padding:5px}} .body b.archive-image-text{{color:#004a80}} a{{color:#005599}}</style></head><body bgcolor="#ffffff"><center><table width="732" border="0" cellpadding="0" cellspacing="0"><tr><td><a href="{home}"><img src="{logo}" width="182" height="35" border="0" alt="AOL.COM"></a></td></tr><tr><td><img src="{nav}" width="732" height="33" usemap="#nav" border="0" alt="AOL navigation"><map name="nav"><area shape="rect" coords="1,1,122,24" href="{home}" alt="AOL.COM Main"><area shape="rect" coords="123,1,243,24" href="{what}" alt="What is AOL?"><area shape="rect" coords="243,1,364,24" href="{why}" alt="Why Choose AOL?"><area shape="rect" coords="364,1,485,24" href="{price}" alt="Price Plans"><area shape="rect" coords="485,1,606,24" href="{help}" alt="How Can We Help?"><area shape="rect" coords="606,1,732,24" href="{downloads}" alt="AOL Downloads"></map></td></tr><tr><td><div class="body"><img src="{banner}" border="0" alt="{title}">{body}</div><p><a href="{home}">AOL.COM Main</a></p></td></tr></table></center></body></html>"##,what=url("/whatis/index.adp"),why=url("/why_choose_aol.adp"),price=url("/price_plans/index.adp"),help=url("/help.adp"),downloads=url("/aol_downloads.adp"));
 Some(HttpResponse::ok("text/html; charset=utf-8",html.into_bytes(),"aol-2004-archive-section"))
}
