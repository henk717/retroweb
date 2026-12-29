//! Bounded per-article feed images converted to GIF for vintage browsers.
//! Only current cached-article IDs are routed here; callers cannot supply URLs.
use std::io::Cursor;
use std::net::{IpAddr, SocketAddr};
use std::time::Duration;
use futures_util::StreamExt;
use image::{ImageReader, ImageFormat};
use crate::config::AppState;
use crate::http_wire::HttpResponse;
use crate::rss_feeds::NewsArticle;

fn public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            let [a,b,c,_] = v.octets();
            !(a == 0 || a == 10 || a == 127 || a >= 224 ||
              (a == 100 && (64..=127).contains(&b)) || (a == 169 && b == 254) ||
              (a == 172 && (16..=31).contains(&b)) ||
              (a == 192 && (b == 168 || (b == 0 && (c == 0 || c == 2)))) ||
              (a == 198 && (b == 18 || b == 19 || (b == 51 && c == 100))) ||
              (a == 203 && b == 0 && c == 113))
        }
        IpAddr::V6(v) => {
            let s=v.segments();
            (s[0] & 0xe000)==0x2000 && s[0]!=0x2002 && !(s[0]==0x2001 && (s[1]==0 || s[1]==0xdb8))
        }
    }
}

fn thumbnail(data: &[u8]) -> anyhow::Result<Vec<u8>> {
    let mut reader=ImageReader::new(Cursor::new(data)).with_guessed_format()?;
    match reader.format() {
        Some(ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::Gif | ImageFormat::WebP) => {},
        _ => anyhow::bail!("unsupported image"),
    }
    let mut limits=image::Limits::default();
    limits.max_image_width=Some(4096); limits.max_image_height=Some(4096); limits.max_alloc=Some(32*1024*1024);
    reader.limits(limits);
    let img=reader.decode()?.thumbnail(150,100).to_rgba8();
    let mut result=Vec::new();
    image::codecs::gif::GifEncoder::new(&mut result).encode_frame(image::Frame::new(img))?;
    Ok(result)
}

async fn fetch(url: &str) -> anyhow::Result<Vec<u8>> {
    let parsed=url::Url::parse(url)?;
    if !matches!(parsed.scheme(),"http"|"https") || !parsed.username().is_empty() || parsed.password().is_some() { anyhow::bail!("unsupported URL"); }
    let host=parsed.host_str().ok_or_else(|| anyhow::anyhow!("missing host"))?.trim_matches(['[',']']);
    let port=parsed.port_or_known_default().ok_or_else(|| anyhow::anyhow!("missing port"))?;
    if (parsed.scheme()=="http" && port!=80) || (parsed.scheme()=="https" && port!=443) { anyhow::bail!("unsupported port"); }
    let addrs:Vec<SocketAddr>=tokio::time::timeout(Duration::from_secs(4),crate::ape_net::resolve_host_once(host,port)).await??;
    if addrs.is_empty() || addrs.iter().any(|a| !public_ip(a.ip())) { anyhow::bail!("non-public image destination"); }
    // Disable proxies and redirects and pin the validated addresses to prevent
    // redirects, DNS rebinding, and image metadata acting as an SSRF proxy.
    let client=crate::ape_net::http_client_builder().no_proxy().redirect(reqwest::redirect::Policy::none())
        .resolve_to_addrs(host,&addrs).timeout(Duration::from_secs(8)).build()?;
    let response=client.get(parsed).header("User-Agent",concat!("RetroWeb/", env!("CARGO_PKG_VERSION"), " RSS image reader")).send().await?;
    if !response.status().is_success() { anyhow::bail!("image HTTP failure"); }
    if response.content_length().is_some_and(|n| n>3_000_000) { anyhow::bail!("image too large"); }
    let mut body=Vec::new(); let mut stream=response.bytes_stream();
    while let Some(chunk)=stream.next().await {
        let chunk=chunk?;
        if body.len()+chunk.len()>3_000_000 { anyhow::bail!("image too large"); }
        body.extend_from_slice(&chunk);
    }
    tokio::task::spawn_blocking(move || thumbnail(&body)).await?
}

pub async fn serve(state: &AppState, article: &NewsArticle) -> HttpResponse {
    let Some(url)=article.image_url.as_ref() else { return HttpResponse::retro_error(404,"Not Found","No image","This article has no image."); };
    let key=format!("{}|{}",article.id,url);
    if let Some(gif)=state.news_image_cache.read().await.get(&key).cloned() {
        return HttpResponse::ok("image/gif",gif,"rss-image").with_header("Cache-Control","public, max-age=3600");
    }
    match fetch(url).await {
        Ok(gif) => {
            let mut cache=state.news_image_cache.write().await;
            if cache.len()>=128 { cache.clear(); }
            cache.insert(key,gif.clone());
            HttpResponse::ok("image/gif",gif,"rss-image").with_header("Cache-Control","public, max-age=3600")
        }
        Err(e) => {
            tracing::debug!(error=%e,"RSS thumbnail unavailable");
            HttpResponse::retro_error(404,"Not Found","Image unavailable","The source image could not be retrieved.")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn public_address_filter() {
        for ip in ["127.0.0.1","10.0.0.1","169.254.169.254","192.168.1.2","100.64.1.1","::1","fc00::1","::ffff:127.0.0.1","2001:db8::1"] { assert!(!public_ip(ip.parse().unwrap()),"{ip}"); }
        assert!(public_ip("9.9.9.9".parse().unwrap())); assert!(public_ip("2606:4700:4700::1111".parse().unwrap()));
    }
    #[test] fn png_to_gif_is_bounded() {
        use image::ImageEncoder;
        let data=vec![255u8; 400*200*4]; let mut png=Vec::new();
        image::codecs::png::PngEncoder::new(&mut png).write_image(&data,400,200,image::ExtendedColorType::Rgba8).unwrap();
        let gif=thumbnail(&png).unwrap(); assert!(gif.starts_with(b"GIF89a"));
        let img=image::load_from_memory(&gif).unwrap(); assert_eq!((img.width(),img.height()),(150,75));
        assert!(thumbnail(b"not image").is_err());
    }
}
