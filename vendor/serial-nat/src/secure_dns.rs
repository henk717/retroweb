//! DNS-over-HTTPS for the built-in PPP/SLIP resolver. No plaintext bootstrap or
//! environment proxy: only the fixed, TLS-authenticated resolver is contacted.
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4};
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream, UdpSocket};
use tokio::sync::Semaphore;

const DNS_MIME: &str = "application/dns-message";
const MAX_QUERY: usize = 4096;
const MAX_RESPONSE: usize = 65535;
const IO_TIMEOUT: Duration = Duration::from_secs(8);

// Pin the provider addresses without using an OS DNS bootstrap. The hostname
// remains the authenticated TLS server identity, and redirects are disabled.
const PROVIDERS: [(&str, &str, [[u8; 4]; 2]); 2] = [
    (
        "https://cloudflare-dns.com/dns-query",
        "cloudflare-dns.com",
        [[1, 1, 1, 1], [1, 0, 0, 1]],
    ),
    (
        "https://dns.quad9.net/dns-query",
        "dns.quad9.net",
        [[9, 9, 9, 9], [149, 112, 112, 112]],
    ),
];

fn client() -> io::Result<&'static reqwest::Client> {
    static CLIENT: OnceLock<Result<reqwest::Client, String>> = OnceLock::new();
    CLIENT
        .get_or_init(|| {
            let mut builder = reqwest::Client::builder()
                .no_proxy()
                .https_only(true)
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(2))
                .timeout(Duration::from_secs(3));
            for (_, host, ips) in PROVIDERS {
                builder =
                    builder.resolve_to_addrs(host, &ips.map(|ip| SocketAddr::from((ip, 443))));
            }
            builder.build().map_err(|e| e.to_string())
        })
        .as_ref()
        .map_err(|e| io::Error::other(e.clone()))
}

fn invalid() -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, "invalid DNS message")
}

fn read_name(message: &[u8], start: usize) -> Option<(Vec<u8>, usize)> {
    let mut pos = start;
    let mut end = None;
    let mut name = Vec::new();
    for _ in 0..128 {
        let n = *message.get(pos)?;
        if n & 0xc0 == 0xc0 {
            let next = *message.get(pos + 1)?;
            end.get_or_insert(pos + 2);
            pos = ((usize::from(n & 0x3f)) << 8) | usize::from(next);
        } else if n == 0 {
            name.push(0);
            return Some((name, end.unwrap_or(pos + 1)));
        } else if n <= 63 {
            let label = message.get(pos + 1..pos + 1 + usize::from(n))?;
            if name.len() + label.len() + 2 > 255 {
                return None;
            }
            name.push(n);
            name.extend(label.iter().map(u8::to_ascii_lowercase));
            pos += 1 + usize::from(n);
        } else {
            return None;
        }
    }
    None
}

#[derive(PartialEq, Eq)]
struct Question {
    name: Vec<u8>,
    kind: u16,
    class: u16,
}
fn question(message: &[u8]) -> Option<(Question, usize)> {
    if message.len() < 12 || message[4..6] != [0, 1] {
        return None;
    }
    let (name, end) = read_name(message, 12)?;
    let fields = message.get(end..end + 4)?;
    Some((
        Question {
            name,
            kind: u16::from_be_bytes([fields[0], fields[1]]),
            class: u16::from_be_bytes([fields[2], fields[3]]),
        },
        end + 4,
    ))
}

fn valid_query(query: &[u8]) -> bool {
    query.len() <= MAX_QUERY && question(query).is_some()
        && query[2] & 0xf8 == 0 // query, standard opcode
        && query[6..10] == [0, 0, 0, 0] // no answer/authority records
}
fn validate_response(query: &[u8], response: &[u8]) -> bool {
    response.len() >= 12
        && response.len() <= MAX_RESPONSE
        && response[..2] == query[..2]
        && response[2] & 0xf8 == 0x80
        && question(query)
            .zip(question(response))
            .is_some_and(|((q, _), (r, _))| q == r)
}

async fn post_query(client: &reqwest::Client, endpoint: &str, query: &[u8]) -> io::Result<Vec<u8>> {
    if !valid_query(query) {
        return Err(invalid());
    }
    let mut response = client
        .post(endpoint)
        .header(reqwest::header::CONTENT_TYPE, DNS_MIME)
        .header(reqwest::header::ACCEPT, DNS_MIME)
        .body(query.to_vec())
        .send()
        .await
        .map_err(io::Error::other)?
        .error_for_status()
        .map_err(io::Error::other)?;
    if !response
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(';')
                .next()
                .is_some_and(|s| s.trim().eq_ignore_ascii_case(DNS_MIME))
        })
    {
        return Err(invalid());
    }
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(io::Error::other)? {
        if chunk.len() > MAX_RESPONSE.saturating_sub(body.len()) {
            return Err(invalid());
        }
        body.extend_from_slice(&chunk);
    }
    if !validate_response(query, &body) {
        return Err(invalid());
    }
    Ok(body)
}

async fn query_providers(
    client: &reqwest::Client,
    endpoints: &[&str],
    query: &[u8],
) -> io::Result<Vec<u8>> {
    let mut previous = io::Error::new(io::ErrorKind::NotConnected, "encrypted DNS unavailable");
    for &endpoint in endpoints {
        match post_query(client, endpoint, query).await {
            // SERVFAIL/REFUSED may indicate upstream unavailability. An
            // authenticated NXDOMAIN or NODATA is a valid result, not a reason
            // to send a second provider the same name.
            Ok(response) if matches!(response[3] & 15, 2 | 5) => {
                previous = io::Error::new(io::ErrorKind::Other, "encrypted resolver failure");
            }
            Ok(response) => return Ok(response),
            Err(error) => previous = error,
        }
    }
    Err(previous)
}

async fn query_wire(query: &[u8]) -> io::Result<Vec<u8>> {
    query_providers(client()?, &PROVIDERS.map(|(url, _, _)| url), query).await
}

fn error_response(query: &[u8], truncated: bool) -> Option<Vec<u8>> {
    let (q, _) = question(query)?;
    if !valid_query(query) {
        return None;
    }
    let mut response = query[..12].to_vec();
    response[2] |= 0x80;
    if truncated {
        response[2] |= 2;
    }
    response[3] = 0x80 | if truncated { 0 } else { 2 }; // RA; SERVFAIL for unavailable
    response[6..12].fill(0);
    // Re-encode the question without pointers: no dependency on omitted data.
    response.extend(q.name);
    response.extend(q.kind.to_be_bytes());
    response.extend(q.class.to_be_bytes());
    Some(response)
}

fn make_query(host: &str, kind: u16) -> io::Result<Vec<u8>> {
    let host = host.trim_end_matches('.');
    if host.is_empty() || host.len() > 253 {
        return Err(invalid());
    }
    let mut q = vec![0, 0, 1, 0, 0, 1, 0, 0, 0, 0, 0, 0];
    for label in host.split('.') {
        if label.is_empty()
            || label.len() > 63
            || !label
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
        {
            return Err(invalid());
        }
        q.push(label.len() as u8);
        q.extend(label.as_bytes());
    }
    q.push(0);
    q.extend(kind.to_be_bytes());
    q.extend(1u16.to_be_bytes());
    Ok(q)
}

fn answer_addresses(response: &[u8]) -> io::Result<Vec<IpAddr>> {
    let (_, mut pos) = question(response).ok_or_else(invalid)?;
    if response[2] & 2 != 0 || response[3] & 0xf != 0 {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    for _ in 0..u16::from_be_bytes([response[6], response[7]]) {
        pos = read_name(response, pos).ok_or_else(invalid)?.1;
        let h = response.get(pos..pos + 10).ok_or_else(invalid)?;
        let kind = u16::from_be_bytes([h[0], h[1]]);
        let class = u16::from_be_bytes([h[2], h[3]]);
        let len = usize::from(u16::from_be_bytes([h[8], h[9]]));
        pos += 10;
        let data = response.get(pos..pos + len).ok_or_else(invalid)?;
        if class == 1 {
            match (kind, len) {
                (1, 4) => out.push(IpAddr::V4(Ipv4Addr::from(
                    <[u8; 4]>::try_from(data).unwrap(),
                ))),
                (28, 16) => out.push(IpAddr::V6(Ipv6Addr::from(
                    <[u8; 16]>::try_from(data).unwrap(),
                ))),
                _ => {}
            }
        }
        pos += len;
    }
    Ok(out)
}

async fn lookup_kind(host: &str, kind: u16) -> io::Result<Vec<IpAddr>> {
    let query = make_query(host, kind)?;
    answer_addresses(&query_wire(&query).await?)
}

pub async fn lookup_ipv4(host: &str) -> io::Result<Vec<Ipv4Addr>> {
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        return Ok(vec![ip]);
    }
    Ok(lookup_kind(host, 1)
        .await?
        .into_iter()
        .filter_map(|ip| match ip {
            IpAddr::V4(ip) => Some(ip),
            _ => None,
        })
        .collect())
}

/// Resolver for SOCKS clients with encrypted server-side DNS. No getaddrinfo.
pub struct DohResolver;
impl reqwest::dns::Resolve for DohResolver {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_owned();
        Box::pin(async move {
            if let Ok(ip) = host.parse::<IpAddr>() {
                return Ok(Box::new(std::iter::once(SocketAddr::new(ip, 0))) as reqwest::dns::Addrs);
            }
            let (a, aaaa) = tokio::join!(lookup_kind(&host, 1), lookup_kind(&host, 28));
            let addresses: Vec<_> = a
                .unwrap_or_default()
                .into_iter()
                .chain(aaaa.unwrap_or_default())
                .map(|ip| SocketAddr::new(ip, 0))
                .collect();
            if addresses.is_empty() {
                return Err(
                    io::Error::new(io::ErrorKind::NotFound, "DoH name not resolved").into(),
                );
            }
            Ok(Box::new(addresses.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// Process-wide loopback DNS gateway. The bridge can connect only to this
/// address for destination port 53. It never uses the proxy or OS resolver.
pub(crate) fn local_target() -> Option<SocketAddrV4> {
    static TARGET: OnceLock<Option<SocketAddrV4>> = OnceLock::new();
    *TARGET.get_or_init(|| match start_gateway() {
        Ok(addr) => Some(addr),
        Err(error) => {
            eprintln!("serial-nat: secure DNS gateway unavailable: {error}");
            None
        }
    })
}

fn start_gateway() -> io::Result<SocketAddrV4> {
    // Initialize the authenticated HTTP client before advertising the gateway.
    client()?;
    let tcp = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    let addr = match tcp.local_addr()? {
        SocketAddr::V4(a) => a,
        _ => return Err(invalid()),
    };
    let udp = std::net::UdpSocket::bind(addr)?;
    tcp.set_nonblocking(true)?;
    udp.set_nonblocking(true)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    std::thread::Builder::new()
        .name("retroweb-doh".into())
        .spawn(move || {
            runtime.block_on(async move {
                let (Ok(tcp), Ok(udp)) = (TcpListener::from_std(tcp), UdpSocket::from_std(udp))
                else {
                    return;
                };
                let udp = Arc::new(udp);
                tokio::join!(serve_udp(udp), serve_tcp(tcp));
            });
        })?;
    Ok(addr)
}

async fn serve_udp(socket: Arc<UdpSocket>) {
    let mut buf = vec![0; MAX_QUERY + 1];
    let limit = Arc::new(Semaphore::new(64));
    loop {
        let Ok((n, peer)) = socket.recv_from(&mut buf).await else {
            break;
        };
        let query = buf[..n].to_vec();
        if !valid_query(&query) {
            continue;
        }
        let Ok(permit) = limit.clone().try_acquire_owned() else {
            continue;
        };
        let socket = socket.clone();
        tokio::spawn(async move {
            let _permit = permit;
            let response = match query_wire(&query).await {
                Ok(response) if response.len() <= 1232 => Some(response),
                Ok(_) => error_response(&query, true),
                Err(_) => error_response(&query, false),
            };
            if let Some(response) = response {
                let _ = socket.send_to(&response, peer).await;
            }
        });
    }
}
async fn serve_tcp(listener: TcpListener) {
    let limit = Arc::new(Semaphore::new(64));
    while let Ok((stream, _)) = listener.accept().await {
        let Ok(permit) = limit.clone().try_acquire_owned() else {
            continue;
        };
        tokio::spawn(async move {
            let _permit = permit;
            let _ = handle_tcp(stream).await;
        });
    }
}
async fn handle_tcp(mut stream: TcpStream) -> io::Result<()> {
    loop {
        let n = usize::from(
            tokio::time::timeout(IO_TIMEOUT, stream.read_u16())
                .await
                .map_err(io::Error::other)??,
        );
        if n == 0 || n > MAX_QUERY {
            return Err(invalid());
        }
        let mut query = vec![0; n];
        tokio::time::timeout(IO_TIMEOUT, stream.read_exact(&mut query))
            .await
            .map_err(io::Error::other)??;
        if !valid_query(&query) {
            return Err(invalid());
        }
        let response = match query_wire(&query).await {
            Ok(response) => response,
            Err(_) => error_response(&query, false).ok_or_else(invalid)?,
        };
        tokio::time::timeout(IO_TIMEOUT, async {
            stream.write_u16(response.len() as u16).await?;
            stream.write_all(&response).await
        })
        .await
        .map_err(io::Error::other)??;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn answer(query: &[u8]) -> Vec<u8> {
        let mut response = query.to_vec();
        response[2] = 0x81;
        response[3] = 0x80;
        response[6..8].copy_from_slice(&1u16.to_be_bytes());
        response.extend([0xc0, 0x0c, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 192, 0, 2, 1]);
        response
    }
    #[test]
    fn wire_validation_and_addresses() {
        let query = make_query("example.test", 1).unwrap();
        assert!(valid_query(&query));
        let response = answer(&query);
        assert!(validate_response(&query, &response));
        assert_eq!(
            answer_addresses(&response).unwrap(),
            vec![IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1))]
        );
        let mut bad = response.clone();
        bad[0] = 1;
        assert!(!validate_response(&query, &bad));
        let mut bad = response;
        bad[13] = b'x';
        assert!(!validate_response(&query, &bad));
        assert!(!valid_query(&[0; 12]));
        assert!(make_query("bad..test", 1).is_err());
        assert_eq!(error_response(&query, false).unwrap()[3], 0x82);
    }
    #[tokio::test]
    async fn doh_wire_post_and_provider_failover() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let question = make_query("example.test", 1).unwrap();
        let expected = question.clone();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let mut headers = Vec::new();
            while !headers.ends_with(b"\r\n\r\n") {
                headers.push(stream.read_u8().await.unwrap());
                assert!(headers.len() < 8192);
            }
            let headers = String::from_utf8(headers).unwrap().to_ascii_lowercase();
            assert!(headers.starts_with("post /dns-query http/1.1"));
            assert!(headers.contains("content-type: application/dns-message"));
            assert!(headers.contains("accept: application/dns-message"));
            let mut body = vec![0; expected.len()];
            stream.read_exact(&mut body).await.unwrap();
            assert_eq!(body, expected);
            let result = answer(&body);
            stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/dns-message\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", result.len()).as_bytes()).await.unwrap();
            stream.write_all(&result).await.unwrap();
        });
        let http = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(3))
            .build()
            .unwrap();
        let unavailable = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let dead = unavailable.local_addr().unwrap();
        drop(unavailable);
        let result = query_providers(
            &http,
            &[
                &format!("http://{dead}/dns-query"),
                &format!("http://{addr}/dns-query"),
            ],
            &question,
        )
        .await
        .unwrap();
        assert_eq!(result, answer(&question));
        server.await.unwrap();
    }
}
