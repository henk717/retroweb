//! Built-in Multi-Source RSS 2.0 / Atom / RDF / JSON News Feed Crawler & Retro Article Reader.
//!
//! Powers live categorized headlines, summaries, and full-text HTML 3.2 article reader pages
//! across MSN.com, Yahoo!, AOL.com, Prodigy, Mindscape, and Google News search.

use std::sync::Arc;
use std::time::Duration;

use futures_util::future::join_all;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tracing::{info, warn};

use crate::config::AppState;
use crate::html_retro::{find_tag_end, remove_element_block_ci, sanitize_utf8_for_vintage};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RssFeedSource {
    pub name: String,
    pub url: String,
    #[serde(default = "default_feed_cat")]
    pub category: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

fn default_feed_cat() -> String {
    "Top Stories".to_string()
}

fn default_true() -> bool {
    true
}

pub fn default_rss_feeds() -> Vec<RssFeedSource> {
    vec![
        RssFeedSource {
            name: "Hacker News".to_string(),
            url: "https://hn.algolia.com/api/v1/search?tags=front_page&hitsPerPage=15".to_string(),
            category: "Technology".to_string(),
            enabled: false,
        },
        RssFeedSource {
            name: "AllSides".to_string(),
            url: "https://www.allsides.com/rss/news".to_string(),
            category: "World & Top Stories".to_string(),
            enabled: true,
        },
        RssFeedSource {
            name: "Google".to_string(),
            url: "https://news.google.com/rss".to_string(),
            category: "World & Top Stories".to_string(),
            enabled: true,
        },
        RssFeedSource {
            name: "Yahoo".to_string(),
            url: "https://news.yahoo.com/rss".to_string(),
            category: "World & Top Stories".to_string(),
            enabled: true,
        },
        RssFeedSource {
            name: "RealClearPolitics".to_string(),
            url: "https://www.realclearpolitics.com/index.xml".to_string(),
            category: "US News".to_string(),
            enabled: true,
        },
        RssFeedSource {
            name: "Slashdot".to_string(),
            url: "https://rss.slashdot.org/Slashdot/slashdotMain".to_string(),
            category: "Computing".to_string(),
            enabled: true,
        },
        RssFeedSource {
            name: "Hackaday".to_string(),
            url: "https://hackaday.com/blog/feed/".to_string(),
            category: "Technology".to_string(),
            enabled: true,
        },
        RssFeedSource {
            name: "Techmeme".to_string(),
            url: "https://www.techmeme.com/feed.xml".to_string(),
            category: "Technology".to_string(),
            enabled: true,
        },
        RssFeedSource {
            name: "Lobsters".to_string(),
            url: "https://lobste.rs/rss".to_string(),
            category: "Computing".to_string(),
            enabled: true,
        },
    ]
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewsArticle {
    pub id: String,
    pub title: String,
    pub url: String,
    pub source_name: String,
    pub category: String,
    pub author: String,
    pub published: String,
    pub summary: String,
    pub body_paragraphs: Vec<String>,
    /// Optional source-provided public image URL; old cached articles omit this.
    #[serde(default)]
    pub image_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FeedStatus {
    pub name: String,
    pub url: String,
    pub category: String,
    pub enabled: bool,
    pub item_count: usize,
    pub ok: bool,
    pub message: String,
}

/// Spawn periodic background refresh loop so portals always have warm cached articles.
pub fn spawn_background_rss_poller(state: Arc<AppState>) {
    tokio::spawn(async move {
        let _ = refresh_all_feeds(&state, true).await;
        loop {
            let mins = state.settings.read().await.rss_refresh_minutes.max(1);
            tokio::time::sleep(Duration::from_secs(mins * 60)).await;
            let _ = refresh_all_feeds(&state, true).await;
        }
    });
}

/// Ensure feeds have been refreshed within `rss_refresh_minutes` (or immediately if `force` is true).
pub async fn ensure_feeds_fresh(state: &AppState) -> Vec<NewsArticle> {
    let ttl = Duration::from_secs(state.settings.read().await.rss_refresh_minutes.max(1) * 60);
    let stale = match *state.rss_last_refresh.read().await {
        Some(ts) => ts.elapsed() >= ttl,
        None => true,
    };
    let current = state.rss_articles.read().await.clone();
    if stale && current.is_empty() {
        let _ = refresh_all_feeds(state, true).await;
        return state.rss_articles.read().await.clone();
    } else if stale {
        // Trigger non-blocking refresh when cache already has stories
        let client = state.http_client.clone();
        let sources = state.settings.read().await.rss_feeds.clone();
        let data_dir = state.data_dir.clone();
        let (articles, statuses) = crawl_sources(&client, &sources).await;
        if !articles.is_empty() {
            *state.rss_articles.write().await = articles.clone();
            let _ = save_articles_cache(&data_dir, &articles).await;
        }
        *state.rss_feed_status.write().await = statuses;
        *state.rss_last_refresh.write().await = Some(std::time::Instant::now());
        return state.rss_articles.read().await.clone();
    }
    current
}

pub async fn refresh_all_feeds(state: &AppState, force: bool) -> usize {
    if !force {
        let ttl = Duration::from_secs(state.settings.read().await.rss_refresh_minutes.max(1) * 60);
        if let Some(ts) = *state.rss_last_refresh.read().await {
            if ts.elapsed() < ttl {
                return state.rss_articles.read().await.len();
            }
        }
    }

    let sources = state.settings.read().await.rss_feeds.clone();
    let (articles, statuses) = crawl_sources(&state.http_client, &sources).await;
    let count = articles.len();

    if !articles.is_empty() {
        *state.rss_articles.write().await = articles.clone();
        let _ = save_articles_cache(&state.data_dir, &articles).await;
    }
    *state.rss_feed_status.write().await = statuses;
    *state.rss_last_refresh.write().await = Some(std::time::Instant::now());

    info!(
        "RSS aggregator refreshed: {count} stories across {} configured feeds",
        sources.len()
    );
    count
}

async fn save_articles_cache(
    data_dir: &std::path::Path,
    articles: &[NewsArticle],
) -> anyhow::Result<()> {
    let p = data_dir.join("cache").join("rss_articles.json");
    if let Some(parent) = p.parent() {
        let _ = tokio::fs::create_dir_all(parent).await;
    }
    let json = serde_json::to_string(articles)?;
    tokio::fs::write(p, json).await?;
    Ok(())
}

async fn crawl_sources(
    client: &reqwest::Client,
    sources: &[RssFeedSource],
) -> (Vec<NewsArticle>, Vec<FeedStatus>) {
    let tasks = sources.iter().cloned().map(|src| {
        let c = client.clone();
        async move {
            if !src.enabled {
                return (
                    Vec::new(),
                    FeedStatus {
                        name: src.name,
                        url: src.url,
                        category: src.category,
                        enabled: false,
                        item_count: 0,
                        ok: true,
                        message: "Disabled".to_string(),
                    },
                );
            }
            match fetch_single_feed(&c, &src).await {
                Ok(items) => {
                    let n = items.len();
                    (
                        items,
                        FeedStatus {
                            name: src.name,
                            url: src.url,
                            category: src.category,
                            enabled: true,
                            item_count: n,
                            ok: true,
                            message: format!("{n} articles"),
                        },
                    )
                }
                Err(e) => {
                    warn!("RSS feed '{}' failed: {e}", src.name);
                    (
                        Vec::new(),
                        FeedStatus {
                            name: src.name,
                            url: src.url,
                            category: src.category,
                            enabled: true,
                            item_count: 0,
                            ok: false,
                            message: e.to_string(),
                        },
                    )
                }
            }
        }
    });

    let results = join_all(tasks).await;
    let mut per_source_lists: Vec<Vec<NewsArticle>> = Vec::new();
    let mut statuses = Vec::new();

    for (items, st) in results {
        if !items.is_empty() {
            per_source_lists.push(items);
        }
        statuses.push(st);
    }

    // Interleave round-robin across feeds so frontpages feature diverse sources!
    let mut merged = Vec::new();
    let mut seen_ids = std::collections::HashSet::new();
    let max_len = per_source_lists.iter().map(|v| v.len()).max().unwrap_or(0);
    for idx in 0..max_len {
        for list in &per_source_lists {
            if let Some(art) = list.get(idx) {
                if seen_ids.insert(art.id.clone()) {
                    merged.push(art.clone());
                }
            }
        }
    }

    (merged, statuses)
}

async fn fetch_single_feed(
    client: &reqwest::Client,
    src: &RssFeedSource,
) -> anyhow::Result<Vec<NewsArticle>> {
    let resp = client
        .get(&src.url)
        .header(
            "User-Agent",
            concat!("RetroWeb/", env!("CARGO_PKG_VERSION"), " (+self-hosted-retro-rss-aggregator)"),
        )
        .header(
            "Accept",
            "application/rss+xml, application/atom+xml, application/xml, text/xml, application/json, */*",
        )
        .timeout(Duration::from_secs(7))
        .send()
        .await?;

    if !resp.status().is_success() {
        anyhow::bail!("HTTP {}", resp.status());
    }

    let body = resp.text().await?;
    let trimmed = body.trim_start();

    if trimmed.starts_with('{') {
        return Ok(parse_hn_algolia_json(&body, src));
    }

    Ok(parse_rss_or_atom_xml(&body, src))
}

fn parse_hn_algolia_json(raw: &str, src: &RssFeedSource) -> Vec<NewsArticle> {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let Some(hits) = val.get("hits").and_then(|h| h.as_array()) else {
        return out;
    };

    for h in hits.iter().take(18) {
        let title = h.get("title").and_then(|x| x.as_str()).unwrap_or("").trim();
        if title.is_empty() {
            continue;
        }
        let obj_id = h.get("objectID").and_then(|x| x.as_str()).unwrap_or("0");
        let raw_url = h
            .get("url")
            .and_then(|x| x.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("https://news.ycombinator.com/item?id={obj_id}"));
        let points = h.get("points").and_then(|x| x.as_u64()).unwrap_or(0);
        let comments = h.get("num_comments").and_then(|x| x.as_u64()).unwrap_or(0);
        let author = h.get("author").and_then(|x| x.as_str()).unwrap_or("hn");
        let date = h
            .get("created_at")
            .and_then(|x| x.as_str())
            .map(|d| d.chars().take(10).collect::<String>())
            .unwrap_or_else(|| "Today".to_string());
        let story_text = h.get("story_text").and_then(|x| x.as_str()).unwrap_or("");

        let mut paras = html_to_clean_paragraphs(story_text);
        let summary = if let Some(first) = paras.first() {
            truncate_words(first, 220)
        } else {
            let domain = url::Url::parse(&raw_url)
                .ok()
                .and_then(|u| u.host_str().map(|s| s.to_string()))
                .unwrap_or_else(|| "news.ycombinator.com".to_string());
            let s = format!(
                "Trending dispatch via {} ({points} points, {comments} reader comments posted by {author}).",
                domain
            );
            paras.push(s.clone());
            s
        };

        out.push(NewsArticle {
            id: make_article_id(&raw_url, title),
            title: clean_vintage_text(title),
            url: raw_url.replace("https://", "http://"),
            source_name: src.name.clone(),
            category: src.category.clone(),
            author: clean_vintage_text(author),
            published: date,
            summary,
            body_paragraphs: paras,
            image_url: None,
        });
    }
    out
}

/// Pure-Rust parser for RSS 2.0 (`<item>`), RSS 1.0/RDF (`<item>`), and Atom (`<entry>`).
pub fn parse_rss_or_atom_xml(xml: &str, src: &RssFeedSource) -> Vec<NewsArticle> {
    let mut items = extract_all_tag_blocks(xml, "item");
    let is_atom = items.is_empty();
    if is_atom {
        items = extract_all_tag_blocks(xml, "entry");
    }

    let mut out = Vec::new();
    for block in items.into_iter().take(18) {
        let raw_title = extract_first_tag_value(&block, &["title"]).unwrap_or_default();
        let title = clean_vintage_text(&strip_all_tags(&decode_xml_entities(&raw_title)));
        if title.is_empty() {
            continue;
        }

        let link = if is_atom {
            extract_atom_link(&block)
                .or_else(|| extract_first_tag_value(&block, &["link", "id"]))
                .unwrap_or_default()
        } else {
            extract_first_tag_value(&block, &["link", "guid"]).unwrap_or_default()
        };
        let link = decode_xml_entities(link.trim());
        if link.is_empty() {
            continue;
        }

        let raw_desc = extract_first_tag_value(
            &block,
            &["content:encoded", "content", "description", "summary"],
        )
        .unwrap_or_default();
        let decoded_desc = decode_xml_entities(&raw_desc);
        let mut paras = html_to_clean_paragraphs(&decoded_desc);

        let summary = if let Some(first) = paras.first() {
            truncate_words(first, 240)
        } else {
            let plain = clean_vintage_text(&strip_all_tags(&decoded_desc));
            if !plain.is_empty() {
                let s = truncate_words(&plain, 240);
                paras.push(plain);
                s
            } else {
                format!("Dispatched by {} ({})", src.name, src.category)
            }
        };

        let pub_raw =
            extract_first_tag_value(&block, &["pubDate", "dc:date", "published", "updated"])
                .unwrap_or_default();
        let published = shorten_pub_date(&clean_vintage_text(&strip_all_tags(&pub_raw)));

        let author_raw = extract_first_tag_value(&block, &["dc:creator", "author", "name"])
            .unwrap_or_else(|| src.name.clone());
        let author = clean_vintage_text(&strip_all_tags(&decode_xml_entities(&author_raw)));

        out.push(NewsArticle {
            id: make_article_id(&link, &title),
            title,
            url: link.replace("https://", "http://"),
            source_name: src.name.clone(),
            category: src.category.clone(),
            author,
            published,
            summary,
            body_paragraphs: paras,
            image_url: extract_feed_image(&block, &decoded_desc, &src.url),
        });
    }

    out
}

/// Extract per-story media metadata, never a feed-wide logo.
fn extract_feed_image(block: &str, description: &str, base: &str) -> Option<String> {
    fn tag_url(text: &str, name: &str) -> Vec<String> {
        let lower = text.to_ascii_lowercase();
        let pattern = format!("<{name}");
        let mut pos = 0; let mut out = Vec::new();
        while let Some(i) = lower[pos..].find(&pattern) {
            let start = pos + i;
            let Some(next) = lower.as_bytes().get(start + pattern.len()) else { break };
            if !matches!(*next, b' ' | b'\t' | b'\r' | b'\n' | b'>' | b'/') { pos=start+pattern.len(); continue; }
            let Some(end) = find_tag_end(text, start) else { break };
            let tag=&text[start..=end];
            let typ=extract_attr_from_tag(tag,"type").unwrap_or_default().to_ascii_lowercase();
            let medium=extract_attr_from_tag(tag,"medium").unwrap_or_default().to_ascii_lowercase();
            if (typ.is_empty() || typ.starts_with("image/")) && (medium.is_empty() || medium == "image") {
                if let Some(url) = extract_attr_from_tag(tag, if name == "img" {"src"} else {"url"}) { out.push(url); }
            }
            pos=end+1;
        }
        out
    }
    let base=url::Url::parse(base).ok()?;
    for raw in tag_url(block,"media:thumbnail").into_iter()
        .chain(tag_url(block,"media:content"))
        .chain(tag_url(block,"enclosure"))
        .chain(tag_url(description,"img")) {
        let value=decode_xml_entities(&raw);
        if let Ok(url)=base.join(value.trim()) {
            if matches!(url.scheme(),"http"|"https") && url.host_str().is_some() && url.username().is_empty() && url.password().is_none() {
                return Some(url.to_string());
            }
        }
    }
    None
}

/// Fetch or return cached readable article paragraphs so MSN / Yahoo! / AOL / Prodigy can
/// display a full newspaper-style story right inside their 1990s reader template!
pub async fn get_or_fetch_article_paragraphs(
    state: &AppState,
    article: &NewsArticle,
) -> Vec<String> {
    let existing_chars: usize = article.body_paragraphs.iter().map(|p| p.len()).sum();
    if article.body_paragraphs.len() >= 3 || existing_chars >= 550 {
        return article.body_paragraphs.clone();
    }

    if let Some(cached) = state
        .full_article_cache
        .read()
        .await
        .get(&article.id)
        .cloned()
    {
        if !cached.is_empty() {
            return cached;
        }
    }

    let https_url = if let Some(rest) = article.url.strip_prefix("http://") {
        format!("https://{rest}")
    } else {
        article.url.clone()
    };

    if let Ok(resp) = state
        .http_client
        .get(&https_url)
        .header(
            "User-Agent",
            concat!("Mozilla/5.0 (compatible; RetroWeb/", env!("CARGO_PKG_VERSION"), "; Vintage-News-Reader)"),
        )
        .timeout(Duration::from_secs(5))
        .send()
        .await
    {
        if resp.status().is_success() {
            if let Ok(html) = resp.text().await {
                let extracted = extract_readable_article_paragraphs(&html);
                if !extracted.is_empty() {
                    state
                        .full_article_cache
                        .write()
                        .await
                        .insert(article.id.clone(), extracted.clone());
                    return extracted;
                }
            }
        }
    }

    article.body_paragraphs.clone()
}

fn extract_readable_article_paragraphs(html: &str) -> Vec<String> {
    let mut cleaned = html.to_string();
    for tag in [
        "script", "style", "svg", "nav", "header", "footer", "aside", "form", "noscript",
    ] {
        cleaned = remove_element_block_ci(&cleaned, tag);
    }

    let mut out = Vec::new();
    for p_block in extract_all_tag_blocks(&cleaned, "p") {
        let txt = clean_vintage_text(&strip_all_tags(&decode_xml_entities(&p_block)));
        let trimmed = txt.trim();
        if trimmed.len() >= 55
            && !trimmed.starts_with("Cookie")
            && !trimmed.contains("All rights reserved")
            && !trimmed.contains("Subscribe to our newsletter")
        {
            out.push(trimmed.to_string());
            if out.len() >= 18 {
                break;
            }
        }
    }
    out
}

fn html_to_clean_paragraphs(fragment: &str) -> Vec<String> {
    let mut s = fragment.to_string();
    for tag in ["script", "style", "svg"] {
        s = remove_element_block_ci(&s, tag);
    }
    for br in [
        "</p>", "</P>", "<br>", "<br/>", "<br />", "<BR>", "</div>", "</li>",
    ] {
        s = s.replace(br, "\n\n");
    }
    let plain = clean_vintage_text(&strip_all_tags(&decode_xml_entities(&s)));
    plain
        .split("\n\n")
        .map(|chunk| chunk.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|line| line.len() >= 18)
        .take(16)
        .collect()
}

fn extract_all_tag_blocks(xml: &str, tag: &str) -> Vec<String> {
    let lower = xml.to_ascii_lowercase();
    let open_pat = format!("<{tag}");
    let close_pat = format!("</{tag}>");
    let mut blocks = Vec::new();
    let mut idx = 0;

    while let Some(rel) = lower[idx..].find(&open_pat) {
        let s = idx + rel;
        let next = lower.as_bytes().get(s + open_pat.len()).copied();
        if !matches!(next, Some(b'>' | b' ' | b'\t' | b'\r' | b'\n')) {
            idx = s + open_pat.len();
            continue;
        }
        let Some(open_end) = find_tag_end(xml, s) else {
            break;
        };
        if xml[s..=open_end].ends_with("/>") {
            idx = open_end + 1;
            continue;
        }
        let content_start = open_end + 1;
        if let Some(close_rel) = lower[content_start..].find(&close_pat) {
            let content_end = content_start + close_rel;
            blocks.push(xml[content_start..content_end].to_string());
            idx = content_end + close_pat.len();
        } else {
            break;
        }
    }
    blocks
}

fn extract_first_tag_value(block: &str, candidates: &[&str]) -> Option<String> {
    let lower = block.to_ascii_lowercase();
    for tag in candidates {
        let t_low = tag.to_ascii_lowercase();
        let open_pat = format!("<{t_low}");
        let close_pat = format!("</{t_low}>");
        let mut search_from = 0;
        while let Some(rel) = lower[search_from..].find(&open_pat) {
            let s = search_from + rel;
            let next = lower.as_bytes().get(s + open_pat.len()).copied();
            if !matches!(next, Some(b'>' | b' ' | b'\t' | b'\r' | b'\n')) {
                search_from = s + open_pat.len();
                continue;
            }
            let Some(open_end) = find_tag_end(block, s) else {
                break;
            };
            if block[s..=open_end].ends_with("/>") {
                search_from = open_end + 1;
                continue;
            }
            let start = open_end + 1;
            if let Some(close_rel) = lower[start..].find(&close_pat) {
                let raw = block[start..start + close_rel].trim();
                let unwrapped = unwrap_cdata(raw);
                if !unwrapped.trim().is_empty() {
                    return Some(unwrapped);
                }
                search_from = start + close_rel + close_pat.len();
            } else {
                break;
            }
        }
    }
    None
}

fn extract_atom_link(block: &str) -> Option<String> {
    let lower = block.to_ascii_lowercase();
    let mut idx = 0;
    let mut fallback = None;

    while let Some(rel) = lower[idx..].find("<link") {
        let s = idx + rel;
        let Some(end) = find_tag_end(block, s) else {
            break;
        };
        let tag = &block[s..=end];
        let tag_low = tag.to_ascii_lowercase();
        if let Some(href) = extract_attr_from_tag(tag, "href") {
            if tag_low.contains("rel=\"alternate\"") || !tag_low.contains("rel=") {
                return Some(href);
            }
            if fallback.is_none() {
                fallback = Some(href);
            }
        }
        idx = end + 1;
    }
    fallback
}

fn extract_attr_from_tag(tag: &str, attr_name: &str) -> Option<String> {
    let low = tag.to_ascii_lowercase();
    let needle = format!("{attr_name}=");
    let pos = low.find(&needle)?;
    let rest = tag[pos + needle.len()..].trim_start();
    if let Some(stripped) = rest.strip_prefix('"') {
        return stripped.split('"').next().map(|s| s.to_string());
    }
    if let Some(stripped) = rest.strip_prefix('\'') {
        return stripped.split('\'').next().map(|s| s.to_string());
    }
    rest.split_whitespace()
        .next()
        .map(|s| s.trim_end_matches(['>', '/']).to_string())
}

fn unwrap_cdata(raw: &str) -> String {
    let mut out = raw.to_string();
    while let Some(start) = out.find("<![CDATA[") {
        if let Some(end_rel) = out[start + 9..].find("]]>") {
            let inner = &out[start + 9..start + 9 + end_rel];
            out = format!(
                "{}{}{}",
                &out[..start],
                inner,
                &out[start + 9 + end_rel + 3..]
            );
        } else {
            break;
        }
    }
    out
}

pub fn decode_xml_entities(input: &str) -> String {
    let s = unwrap_cdata(input);
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();

    while let Some(ch) = chars.next() {
        if ch == '&' {
            let mut ent = String::new();
            let mut terminated = false;
            for _ in 0..12 {
                if let Some(&c) = chars.peek() {
                    if c == ';' {
                        chars.next();
                        terminated = true;
                        break;
                    }
                    if c.is_ascii_alphanumeric() || c == '#' {
                        ent.push(c);
                        chars.next();
                    } else {
                        break;
                    }
                } else {
                    break;
                }
            }
            if terminated {
                match ent.as_str() {
                    "amp" => out.push('&'),
                    "lt" => out.push('<'),
                    "gt" => out.push('>'),
                    "quot" => out.push('"'),
                    "apos" | "#39" | "#039" => out.push('\''),
                    "nbsp" | "#160" => out.push(' '),
                    "ndash" | "#8211" => out.push('-'),
                    "mdash" | "#8212" => out.push_str("--"),
                    "rsquo" | "lsquo" | "#8217" | "#8216" => out.push('\''),
                    "ldquo" | "rdquo" | "#8220" | "#8221" => out.push('"'),
                    "hellip" | "#8230" => out.push_str("..."),
                    _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                        if let Ok(code) = u32::from_str_radix(&ent[2..], 16) {
                            if let Some(decoded) = char::from_u32(code) {
                                out.push(decoded);
                                continue;
                            }
                        }
                        out.push('&');
                        out.push_str(&ent);
                        out.push(';');
                    }
                    _ if ent.starts_with('#') => {
                        if let Ok(code) = ent[1..].parse::<u32>() {
                            if let Some(decoded) = char::from_u32(code) {
                                out.push(decoded);
                                continue;
                            }
                        }
                        out.push('&');
                        out.push_str(&ent);
                        out.push(';');
                    }
                    _ => {
                        out.push('&');
                        out.push_str(&ent);
                        out.push(';');
                    }
                }
            } else {
                out.push('&');
                out.push_str(&ent);
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn strip_all_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for ch in s.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out
}

fn clean_vintage_text(s: &str) -> String {
    let collapsed = s.split_whitespace().collect::<Vec<_>>().join(" ");
    sanitize_utf8_for_vintage(&collapsed).replace("&middot;", "-")
}

fn truncate_words(s: &str, max_chars: usize) -> String {
    if s.len() <= max_chars {
        return s.to_string();
    }
    let slice = &s[..max_chars];
    if let Some(sp) = slice.rfind(' ') {
        format!("{}...", &slice[..sp])
    } else {
        format!("{slice}...")
    }
}

fn shorten_pub_date(raw: &str) -> String {
    let t = raw.trim();
    if t.is_empty() {
        return "Today".to_string();
    }
    // RFC 2822 e.g. "Sat, 28 Nov 2026 02:15:00 GMT" -> "Sat, 28 Nov 2026"
    let words: Vec<&str> = t.split_whitespace().collect();
    if words.len() >= 4 && words[0].ends_with(',') {
        return words[0..4].join(" ");
    }
    if t.len() >= 10 && t.as_bytes().get(4) == Some(&b'-') {
        return t[..10].to_string();
    }
    t.chars().take(22).collect()
}

fn make_article_id(url: &str, title: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(url.as_bytes());
    hasher.update(b"|");
    hasher.update(title.as_bytes());
    hex::encode(&hasher.finalize()[..6])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn story_image_extraction_and_old_cache_compatibility() {
        let src=RssFeedSource { name:"Test".into(), url:"https://news.example/feeds/rss.xml".into(), category:"World".into(), enabled:true };
        let xml=r#"<rss><channel><item><title>First</title><link>https://news.example/a</link><media:thumbnail url="/pic.jpg?a=1&amp;b=2" /></item><item><title>Second</title><link>https://news.example/b</link><enclosure type="audio/mpeg" url="https://news.example/not-image.mp3"/><description><![CDATA[<p>Hello<img src="../photo.png"></p>]]></description></item></channel></rss>"#;
        let articles=parse_rss_or_atom_xml(xml,&src);
        assert_eq!(articles[0].image_url.as_deref(),Some("https://news.example/pic.jpg?a=1&b=2"));
        assert_eq!(articles[1].image_url.as_deref(),Some("https://news.example/photo.png"));
        let mut old=serde_json::to_value(&articles[0]).unwrap(); old.as_object_mut().unwrap().remove("image_url");
        assert!(serde_json::from_value::<NewsArticle>(old).unwrap().image_url.is_none());
    }

    #[test]
    fn test_parse_rss20_with_cdata_and_entities() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?>
        <rss version="2.0">
          <channel>
            <title>Retro Computing Weekly</title>
            <item>
              <title><![CDATA[3dfx Voodoo2 Hits Store Shelves — Gamers Rejoice!]]></title>
              <link>https://hackaday.com/1998/03/voodoo2/</link>
              <pubDate>Sat, 28 Nov 2026 01:00:00 GMT</pubDate>
              <description><![CDATA[<p> dual-TMU architecture delivers 90 megatexels per second in Quake II &amp; Unreal.</p>]]></description>
            </item>
          </channel>
        </rss>"#;

        let src = RssFeedSource {
            name: "Hackaday".to_string(),
            url: "https://hackaday.com/feed/".to_string(),
            category: "Sci-Tech & Retro".to_string(),
            enabled: true,
        };
        let articles = parse_rss_or_atom_xml(xml, &src);
        assert_eq!(articles.len(), 1);
        assert_eq!(
            articles[0].title,
            "3dfx Voodoo2 Hits Store Shelves -- Gamers Rejoice!"
        );
        assert_eq!(articles[0].url, "http://hackaday.com/1998/03/voodoo2/");
        assert!(articles[0].summary.contains("Quake II & Unreal"));
    }

    #[test]
    fn test_parse_atom_feed() {
        let atom = r#"<?xml version="1.0" encoding="utf-8"?>
        <feed xmlns="http://www.w3.org/2005/Atom">
          <title>Lobsters</title>
          <entry>
            <title>Writing Portable Rust Binaries with Cosmopolitan Libc</title>
            <link rel="alternate" href="https://lobste.rs/s/ape123"/>
            <updated>2026-11-28T02:00:00Z</updated>
            <summary type="html">&lt;p&gt;Single binary across Linux, macOS, and Windows.&lt;/p&gt;</summary>
          </entry>
        </feed>"#;
        let src = RssFeedSource {
            name: "Lobsters".to_string(),
            url: "https://lobste.rs/rss".to_string(),
            category: "Computing".to_string(),
            enabled: true,
        };
        let articles = parse_rss_or_atom_xml(atom, &src);
        assert_eq!(articles.len(), 1);
        assert_eq!(articles[0].url, "http://lobste.rs/s/ape123");
        assert!(articles[0].summary.contains("Single binary"));
    }
}
