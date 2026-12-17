//! AOL.COM portal layouts adapted from original Wayback captures. The archive's
//! executable scripts, remote forms, ads and dated news are deliberately not
//! served; all live content and authentication use RetroWeb's own handlers.
use super::{fetch_live_weather, form_target, href, msn_2003_date, url_encode, webmail_href};
use crate::config::AppState;
use crate::html_retro::LinkMode;
use crate::http_wire::{html_escape, HttpResponse};
use crate::rss_feeds::NewsArticle;
use std::collections::HashMap;

pub(super) async fn render(state: &AppState, articles: &[NewsArticle], params: &HashMap<String,String>, mode: LinkMode, newer: bool) -> HttpResponse {
    let city = params.get("city").map(|s|s.trim()).filter(|s|!s.is_empty()).unwrap_or("Zurich");
    let weather = fetch_live_weather(state, city).await;
    let (search_action, search_hidden) = form_target("http://www.google.com/search", mode);
    let (weather_action, weather_hidden) = form_target("http://www.aol.com/", mode);
    let home = href("http://www.aol.com/", mode);
    let news = href("http://www.aol.com/news", mode);
    let mail = webmail_href("aol", "http://www.aol.com/netmail", mode);
    let login = webmail_href("aol/login", "http://www.aol.com/netmail/login", mode);
    let signup = webmail_href("aol/signup", "http://www.aol.com/netmail/signup", mode);
    let mut headlines = String::new();
    for a in articles.iter().take(6) {
        let url=href(&format!("http://www.aol.com/news?id={}",url_encode(&a.id)),mode);
        headlines.push_str(&format!("&bull; <a href=\"{}\">{}</a><br>\n",html_escape(&url),html_escape(&a.title)));
    }
    if headlines.is_empty() { headlines.push_str("Headlines are temporarily unavailable."); }
    let first = articles.first().map(|a| {
        let u=href(&format!("http://www.aol.com/news?id={}",url_encode(&a.id)),mode);
        format!("<a href=\"{}\">{}</a>",html_escape(&u),html_escape(&a.title))
    }).unwrap_or_else(||"News is temporarily unavailable".to_string());
    let search = |term:&str| href(&format!("http://www.google.com/search?q={}",url_encode(term)),mode);
    let mut centers=String::new();
    for (title, detail) in [
        ("Autos","New Cars, Used Cars, Maintenance"), ("Bus. & Careers","Jobs, Career Finder"),
        ("Computing","Multimedia Plug-ins, Free Software"),("Entertainment","Celebrities, TV, Music, Movies"),
        ("Food & Cooking","Recipes, Local Dining"),("Games","Demos, Games"),("Health","Research an Illness, Calorie Counter"),
        ("Home & Garden","Home Repair, Plant Finder"),("International","Newspapers, Weather"),("Legal","Find A Lawyer"),
        ("Local","Traffic, Things To Do"),("News","Front Page, Weather"),("Personal Finance","Top Stocks, Funds"),
        ("Pictures & Albums","Photo Galleries"),("Real Estate","Home Sale, Apartments"),
        ("Research","Encyclopedia, Genealogy, Science"),("Sports","NBA, NFL, NHL"),("Travel","Destination Guides, Bargains")
    ] {
        let link=if title=="News" { news.clone() } else { search(title) };
        centers.push_str(&format!("<b>&middot; <a href=\"{}\">{}</a></b> | {}...<br>\n",html_escape(&link),html_escape(title),html_escape(detail)));
    }
    let mut forecast=String::new();
    for (day,hi,lo,desc) in weather.forecast.iter().take(3) {
        forecast.push_str(&format!("{}: {}/{} {}<br>",html_escape(day),html_escape(hi),html_escape(lo),html_escape(desc)));
    }
    let weather_box=format!("<b>Weather</b><br>{} <b>{}</b> {}<br><font size=\"1\">{}</font><form method=\"GET\" action=\"{}\">{}<input name=\"city\" size=\"12\" value=\"{}\"><input type=\"submit\" value=\"Go\"></form>",html_escape(&weather.location),html_escape(&weather.temp_c),html_escape(&weather.condition),forecast,html_escape(&weather_action),weather_hidden,html_escape(city));
    let html=if !newer {
        // 4 Nov 1999 source: 585px table, red navigation, Daily Essentials,
        // orange search band and three columns of Web Centers / Shop / Search.
        format!(r##"<!doctype html public "-//W3C//DTD HTML 4.0 Transitional//EN">
<html><head><title>Welcome to AOL.COM</title></head><body bgcolor="#FFFFFF" text="#000000" link="#0000CC" vlink="#660066"><center>
<table width="585" border="0" cellpadding="0" cellspacing="0"><tr><td width="119"><a href="{home}"><img src="{logo}" width="119" height="26" border="0" alt="AOL.COM"></a></td><td bgcolor="#CC0000" align="center"><font face="Arial" size="2" color="#FFFFFF"><b><a href="{search_link}"><font color="#FFFFFF">Search</font></a> | <a href="#centers"><font color="#FFFFFF">Web Centers</font></a> | <a href="{shop}"><font color="#FFFFFF">Shopping</font></a> | <a href="{community}"><font color="#FFFFFF">Community</font></a> | <a href="{download}"><font color="#FFFFFF">Download AOL</font></a></b></font></td></tr></table>
<table width="585" border="0" cellpadding="3" cellspacing="0"><tr valign="top"><td width="119" bgcolor="#000099"><font face="Arial" size="2" color="#FFFFFF"><b>Buy A New Home</b><br>&middot; <a href="{realestate}"><font color="#FFFFFF">Search Listings</font></a><br>&middot; <a href="{realestate}"><font color="#FFFFFF">See Loan Rates</font></a><br>&middot; <a href="{realestate}"><font color="#FFFFFF">Move Planner</font></a></font></td>
<td width="223"><font face="Arial" size="1">{date}</font><br><font face="Arial" size="2"><b>Daily Essentials</b></font><table width="100%" cellpadding="1"><tr valign="top"><td><font face="Arial" size="2">&middot; <a href="{news}">Top News</a><br>&middot; <a href="#weather">Weather</a><br>&middot; <a href="{horoscopes}">Horoscopes</a><br>&middot; <a href="{finance}">Stock Portfolio</a><br>&middot; <a href="{sports}">Sports Scores</a><br>&middot; <a href="{comics}">Comics</a><br>&middot; <a href="{classifieds}">Classifieds</a></font></td><td><font face="Arial" size="2">&middot; <a href="{mail}">AOL Mail</a><br>&middot; <a href="{community}">AOL Instant Messenger</a><br>&middot; <a href="{community}">Hot Chats</a><br>&middot; <a href="{community}">Quick Buddy</a><br>&middot; <a href="{community}">Home Pages</a><br>&middot; <a href="{community}">Love@AOL</a></font></td></tr></table></td>
<td width="243" bgcolor="#FFFFEE"><font face="Arial" size="2"><img src="{news_image}" width="93" height="22" alt="My News"><br>{headlines}</font></td></tr></table>
<table width="585" bgcolor="#FFCC66" cellpadding="3" cellspacing="0"><tr><td><img src="{new_image}" width="71" height="33" border="0" alt="New!"></td><td><form action="{search_action}" method="GET">{search_hidden}<font face="Arial" size="2"><b>Search the Web Here:</b></font> <input name="q" size="27"> <input type="submit" value="Search!"></form></td></tr></table>
<table width="585" cellpadding="3" cellspacing="0"><tr valign="top"><td width="325"><a name="centers"></a><font face="Arial" size="2"><img src="{icon}" width="22" height="22" alt="" align="absmiddle"> <font color="#CC0000"><b><u>Web Centers</u></b></font><br>{centers}</font><hr><a name="weather"></a><font face="Arial" size="2">{weather_box}</font></td>
<td width="125" bgcolor="#FFFFCC"><font face="Arial" size="2"><b><a href="{shop}"><font color="#CC0000">Shop@AOL.COM</font></a></b><br><br>&middot; <a href="{shop}">Apparel</a><br>&middot; <a href="{shop}">Auctions &amp; Outlets</a><br>&middot; <a href="{shop}">Books, Music &amp; Video</a><br>&middot; <a href="{shop}">Computing</a><br>&middot; <a href="{shop}">Flowers &amp; Gifts</a><br>&middot; <a href="{shop}">Home &amp; Garden</a><br>&middot; <a href="{shop}">Sports &amp; Outdoors</a><br>&middot; <a href="{shop}">Travel &amp; Auto</a></font></td>
<td width="125" bgcolor="#FFCC66"><font face="Arial" size="2"><b><a href="{search_link}"><font color="#CC0000">AOL.COM Search</font></a></b><br><br>&middot; <a href="{search_link}">Yellow Pages</a><br>&middot; <a href="{search_link}">White Pages</a><br>&middot; <a href="{mail}">E-mail</a><br>&middot; <a href="{search_link}">Maps &amp; Directions</a><br>&middot; <a href="{search_link}">Newsgroups</a><br><br><b>New</b><br><a href="{signup}">Try AOL Now</a></font></td></tr></table>
<table width="585" cellpadding="3" cellspacing="0"><tr bgcolor="#660066"><td><font face="Arial" size="1" color="#FFFFFF">AMERICA ONLINE, INC.</font></td></tr><tr><td><font face="Arial" size="2">&middot; <a href="{mail}">AOL Mail on the Web</a><br>&middot; <a href="{news}">Get the latest news</a><br>&middot; <a href="{home}">AOL.COM Home</a></font></td></tr><tr bgcolor="#CC0000"><td><font face="Arial" size="2" color="#FFFFFF"><b>Other AOL Sites</b></font></td></tr></table><font face="Arial" size="1">Copyright &copy; America Online, Inc. All rights reserved.</font></center></body></html>"##,
         home=html_escape(&home), logo=href("http://www.aol.com/assets/aol99_logo.gif",mode),news_image=href("http://www.aol.com/assets/aol99_news.gif",mode),new_image=href("http://www.aol.com/assets/aol99_new.gif",mode),icon=href("http://www.aol.com/assets/aol99_webcenters.gif",mode),date=html_escape(&msn_2003_date()),news=html_escape(&news),mail=html_escape(&mail),signup=html_escape(&signup),headlines=headlines,centers=centers,weather_box=weather_box,search_action=html_escape(&search_action),search_hidden=search_hidden,search_link=html_escape(&search("")),shop=html_escape(&search("shopping")),community=html_escape(&href("http://www.retroweb.org/guestbook.html",mode)),download=html_escape(&href("ftp://ftp.retroweb.org/pub/",mode)),realestate=html_escape(&search("real estate")),horoscopes=html_escape(&search("horoscopes")),finance=html_escape(&search("finance")),sports=html_escape(&search("sports")),comics=html_escape(&search("comics")),classifieds=html_escape(&search("classifieds")))
    } else {
        // July 2004's anonymous homepage was the AOL 9.0 marketing page.
        // Retain its logo, blue tab navigation, member sign-on and promo style;
        // integrate the earlier member page's live news/weather instead of the
        // defunct advertising, Flash, and remote AOL authentication services.
        format!(r##"<!DOCTYPE HTML PUBLIC "-//W3C//DTD HTML 4.01 Transitional//EN"><html><head><title>AOL.com - Welcome to America Online</title><meta http-equiv="Content-Type" content="text/html; charset=utf-8"></head>
<body bgcolor="#FFFFFF" text="#000000" link="#005599" vlink="#555588" topmargin="0"><center><table width="732" cellspacing="0" cellpadding="0" border="0"><tr><td><a href="{home}"><img src="{logo}" width="182" height="35" border="0" alt="AOL.com"></a></td><td align="right"><font face="Arial" size="1">{date} &nbsp; <a href="{signup}">Sign up for AOL</a></font></td></tr><tr><td colspan="2"><img src="{nav}" width="732" height="33" usemap="#aolnav" alt="AOL.COM Main | What is AOL? | Why Choose AOL? | Price Plans | How Can We Help? | AOL Downloads" border="0"><map name="aolnav"><area shape="rect" coords="1,1,122,24" href="{home}" alt="AOL.COM Main"><area shape="rect" coords="123,1,243,24" href="{what}" alt="What is AOL?"><area shape="rect" coords="243,1,364,24" href="{why}" alt="Why Choose AOL?"><area shape="rect" coords="364,1,485,24" href="{price}" alt="Price Plans"><area shape="rect" coords="485,1,606,24" href="{help_page}" alt="How Can We Help?"><area shape="rect" coords="606,1,732,24" href="{downloads_page}" alt="AOL Downloads"></map></td></tr></table>
<table width="732" border="0" cellspacing="4" cellpadding="4"><tr valign="top"><td width="535"><table width="100%" bgcolor="#DCEEF8" cellpadding="8" cellspacing="0"><tr><td><font face="Arial" color="#003F75" size="4"><b>Way Beyond E-Mail</b></font><br><font face="Arial" size="2">More ways to share. More ways to get in touch.</font><hr size="1"><font face="Arial" size="3" color="#00558B"><b>AOL News</b></font><br><font face="Arial" size="2"><b>{first}</b><br>{headlines}<a href="{news}">More News &raquo;</a></font></td></tr></table>
<table width="100%" cellpadding="6" cellspacing="3"><tr valign="top"><td width="50%" bgcolor="#F0F6FA"><font face="Arial" size="2">{weather_box}</font></td><td bgcolor="#F0F6FA"><font face="Arial" size="2"><b>Find it Fast</b><br><a href="{news}">Top News</a><br><a href="{mail}">AOL Mail on the Web</a><br><a href="{community}">People Connection</a><br><a href="{downloads_page}">Downloads</a></font></td></tr></table><table width="100%" bgcolor="#DCEEF8" cellpadding="6"><tr><td><form method="GET" action="{search_action}">{search_hidden}<font face="Arial" size="2"><b>Search the Web</b></font> <input name="q" size="30"> <input type="submit" value="Search"></form></td></tr></table></td>
<td width="185" bgcolor="#EAF4FA"><img src="{signon}" width="157" height="17" border="0" alt="AOL Members, Sign On"><br><font face="Arial" size="2">Access e-mail, news, etc.</font><form method="POST" action="{login}"><input type="hidden" name="action" value="login"><font face="Arial" size="2">Screen Name<br><input name="login" size="17"><br>Password<br><input type="password" name="passwd" size="17"><br><input type="submit" value="Sign On"></font></form><font face="Arial" size="2"><a href="{mail}">AOL Mail on the Web</a><br><a href="{signup}">Get a Screen Name</a></font><hr size="1"><img src="{help}" width="141" height="16" border="0" alt="Need help getting started with AOL?"><br><font face="Arial" size="2"><a href="{help_page}">Member Services</a></font></td></tr></table><font face="Arial" size="1"><a href="{home}">AOL.com</a> | <a href="{news}">News</a> | <a href="{mail}">AOL Mail</a> | <a href="{downloads_page}">Download AOL</a><br>Copyright &copy; America Online, Inc. All rights reserved.</font></center></body></html>"##,
        what=href("http://www.aol.com/whatis/index.adp",mode),why=href("http://www.aol.com/why_choose_aol.adp",mode),price=href("http://www.aol.com/price_plans/index.adp",mode),help_page=href("http://www.aol.com/help.adp",mode),downloads_page=href("http://www.aol.com/aol_downloads.adp",mode),home=html_escape(&home),logo=href("http://www.aol.com/assets/aol04_logo.gif",mode),nav=href("http://www.aol.com/assets/aol04_nav.gif",mode),signon=href("http://www.aol.com/assets/aol04_signon.gif",mode),help=href("http://www.aol.com/assets/aol04_help.gif",mode),date=html_escape(&msn_2003_date()),signup=html_escape(&signup),news=html_escape(&news),mail=html_escape(&mail),login=html_escape(&login),community=html_escape(&href("http://www.retroweb.org/guestbook.html",mode)),first=first,headlines=headlines,weather_box=weather_box,search_action=html_escape(&search_action),search_hidden=search_hidden)
    };
    HttpResponse::ok("text/html; charset=utf-8",html.into_bytes(),"startpage-aol")
}
