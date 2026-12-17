//! Network regression tests for the MSNP9 + Passport 1.4 sign-in path.
//! The direct-HTTPS leg injects the same private identity framing as serial-nat;
//! PPP framing and DNS mapping are covered by serial-nat's bridge tests.

use openssl::ssl::{SslConnector, SslMethod, SslVersion};
use openssl::x509::X509;
use std::{pin::Pin, sync::Arc, time::Duration};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio_openssl::SslStream;

use crate::config::{AppState, Config};
use crate::mail_server::MailProvider;
use crate::proxy::{handle_client_connection, handle_transparent_client_connection};

async fn listener(state: Arc<AppState>, transparent: bool) -> std::net::SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let (stream, peer) = listener.accept().await.unwrap();
        if transparent {
            handle_transparent_client_connection(stream, peer.to_string(), state).await;
        } else {
            handle_client_connection(stream, peer.to_string(), state).await;
        }
    });
    addr
}

async fn https_request(
    state: Arc<AppState>,
    transparent: bool,
    host: &str,
    request: &str,
) -> String {
    let addr = listener(state.clone(), transparent).await;
    let mut socket = TcpStream::connect(addr).await.unwrap();
    if transparent {
        socket
            .write_all(format!("RETROWEB-PPP-HTTPS {host}\r\n").as_bytes())
            .await
            .unwrap();
    } else {
        socket
            .write_all(
                format!("CONNECT {host}:443 HTTP/1.1\r\nHost: {host}:443\r\n\r\n").as_bytes(),
            )
            .await
            .unwrap();
        // Do not buffer beyond the CONNECT response before starting TLS.
        let mut header = Vec::new();
        while !header.ends_with(b"\r\n\r\n") {
            header.push(socket.read_u8().await.unwrap());
            assert!(header.len() < 4096);
        }
        assert!(header.starts_with(b"HTTP/1.1 200"));
    }
    let mut builder = SslConnector::builder(SslMethod::tls_client()).unwrap();
    builder.set_security_level(0);
    builder
        .set_min_proto_version(Some(SslVersion::TLS1))
        .unwrap();
    builder
        .set_max_proto_version(Some(SslVersion::TLS1))
        .unwrap();
    builder
        .set_cipher_list("AES128-SHA:DES-CBC3-SHA:RC4-SHA:@SECLEVEL=0")
        .unwrap();
    builder
        .cert_store_mut()
        .add_cert(X509::from_der(state.mitm_authority.ca_certificate_der()).unwrap())
        .unwrap();
    let connector = builder.build();
    let mut config = connector.configure().unwrap();
    config.set_use_server_name_indication(false); // IE on XP
    let ssl = config.into_ssl(host).unwrap();
    let mut tls = SslStream::new(ssl, socket).unwrap();
    tokio::time::timeout(Duration::from_secs(10), Pin::new(&mut tls).connect())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(tls.ssl().version_str(), "TLSv1");
    tls.write_all(request.as_bytes()).await.unwrap();
    let mut response = Vec::new();
    // RetroWeb closes legacy TLS without close_notify, so EOF can be an OpenSSL error.
    let _ = tokio::time::timeout(Duration::from_secs(10), tls.read_to_end(&mut response))
        .await
        .unwrap();
    String::from_utf8(response).unwrap()
}

async fn gateway(state: Arc<AppState>, url: &str, body: &str) -> String {
    let addr = listener(state, false).await;
    let mut stream = TcpStream::connect(addr).await.unwrap();
    let req = format!("POST http://gateway.messenger.hotmail.com{url} HTTP/1.0\r\nHost: gateway.messenger.hotmail.com\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
    stream.write_all(req.as_bytes()).await.unwrap();
    let mut response = String::new();
    tokio::time::timeout(
        Duration::from_secs(10),
        stream.read_to_string(&mut response),
    )
    .await
    .unwrap()
    .unwrap();
    assert!(response.starts_with("HTTP/1.0 200"), "{response}");
    response
}

async fn command(stream: &mut BufReader<TcpStream>, command: &str) -> String {
    stream
        .get_mut()
        .write_all(command.as_bytes())
        .await
        .unwrap();
    let mut line = String::new();
    tokio::time::timeout(Duration::from_secs(5), stream.read_line(&mut line))
        .await
        .unwrap()
        .unwrap();
    line
}

#[tokio::test]
async fn msnp9_passport_login_over_proxy_and_direct_https() {
    let dir = std::env::temp_dir().join(format!(
        "retroweb-msnp-network-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let mut cfg = Config::default();
    cfg.data_dir = dir.to_string_lossy().to_string();
    cfg.https_interception_enabled = true;
    let state = AppState::new(&cfg, reqwest::Client::new()).unwrap();
    state
        .mail_store
        .register_account("alice", MailProvider::Hotmail, "secret", "Alice")
        .await
        .unwrap();

    // Start an HTTP gateway session, and a separate native MSNP session as used by PPP.
    let open = gateway(
        state.clone(),
        "/gateway/gateway.dll?Action=open&Server=NS&IP=messenger.hotmail.com",
        "VER 1 MSNP9 MSNP8 CVR0\r\n",
    )
    .await;
    assert!(open.contains("VER 1 MSNP9"), "{open}");
    let session_id = open
        .lines()
        .find_map(|l| l.strip_prefix("X-MSN-Messenger: SessionID="))
        .unwrap()
        .split(';')
        .next()
        .unwrap();
    let gateway_url = format!("/gateway/gateway.dll?SessionID={session_id}");
    let challenge = gateway(state.clone(), &gateway_url, "CVR 2 0x0409 win 5.1 i386 MSNMSGR 6.0.0602 MSMSGS alice@hotmail.com\r\nUSR 3 TWN I alice@hotmail.com\r\n").await;
    assert!(challenge.contains("USR 3 TWN S"), "{challenge}");

    let native = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let native_addr = native.local_addr().unwrap();
    let native_state = state.clone();
    tokio::spawn(async move {
        let (stream, _) = native.accept().await.unwrap();
        native_state
            .messenger
            .handle_native_connection(stream, &native_state.mail_store)
            .await
            .unwrap();
    });
    let mut ns = BufReader::new(TcpStream::connect(native_addr).await.unwrap());
    assert!(command(&mut ns, "VER 1 MSNP9 MSNP8 CVR0\r\n")
        .await
        .contains("MSNP9"));
    assert!(command(
        &mut ns,
        "CVR 2 0x0409 win 5.1 i386 MSNMSGR 6.0.0602 MSMSGS alice@hotmail.com\r\n"
    )
    .await
    .starts_with("CVR 2"));
    assert!(command(&mut ns, "USR 3 TWN I alice@hotmail.com\r\n")
        .await
        .contains("TWN S"));

    for transparent in [false, true] {
        let nexus = https_request(
            state.clone(),
            transparent,
            "nexus.passport.com",
            "GET /rdr/pprdr.asp HTTP/1.1\r\nHost: nexus.passport.com\r\nConnection: close\r\n\r\n",
        )
        .await;
        assert!(nexus.starts_with("HTTP/1.0 200"), "{nexus}");
        assert!(
            nexus.contains("PassportURLs: DALogin=https://login.passport.com/login"),
            "{nexus}"
        );
        let request = "GET /login HTTP/1.1\r\nHost: login.passport.com\r\nAuthorization: Passport1.4 sign-in=alice%40hotmail.com,pwd=secret\r\nConnection: close\r\n\r\n";
        let login = https_request(state.clone(), transparent, "login.passport.com", request).await;
        assert!(login.starts_with("HTTP/1.0 200"), "{login}");
        let token = login
            .split("from-PP='")
            .nth(1)
            .unwrap()
            .split('\'')
            .next()
            .unwrap();
        if transparent {
            let result = command(&mut ns, &format!("USR 4 TWN S {token}\r\n")).await;
            assert!(result.starts_with("USR 4 OK alice@hotmail.com"), "{result}");
        } else {
            let result = gateway(
                state.clone(),
                &gateway_url,
                &format!("USR 4 TWN S {token}\r\n"),
            )
            .await;
            assert!(result.contains("USR 4 OK alice@hotmail.com"), "{result}");
        }
    }
    // The native switchboard must not wait for an invented CRLF after MSG's
    // length-framed payload; real clients can send exactly the payload bytes.
    let mut profile_header = String::new();
    ns.read_line(&mut profile_header).await.unwrap();
    assert!(
        profile_header.starts_with("MSG Hotmail Hotmail "),
        "{profile_header}"
    );
    let profile_len: usize = profile_header
        .split_whitespace()
        .last()
        .unwrap()
        .parse()
        .unwrap();
    let mut profile = vec![0; profile_len];
    ns.read_exact(&mut profile).await.unwrap();
    let xfr = command(&mut ns, "XFR 5 SB\r\n").await;
    assert!(xfr.starts_with("XFR 5 SB "), "{xfr}");
    let ticket = xfr.split_whitespace().last().unwrap();
    let sb_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let sb_addr = sb_listener.local_addr().unwrap();
    let sb_state = state.clone();
    tokio::spawn(async move {
        let (stream, _) = sb_listener.accept().await.unwrap();
        sb_state
            .messenger
            .handle_native_connection(stream, &sb_state.mail_store)
            .await
            .unwrap();
    });
    let mut sb = BufReader::new(TcpStream::connect(sb_addr).await.unwrap());
    assert!(
        command(&mut sb, &format!("USR 1 alice@hotmail.com {ticket}\r\n"))
            .await
            .starts_with("USR 1 OK")
    );
    assert!(command(&mut sb, "CAL 2 echo@hotmail.com\r\n")
        .await
        .starts_with("CAL 2 RINGING"));
    let mut join = String::new();
    sb.read_line(&mut join).await.unwrap();
    assert!(join.starts_with("JOI echo@hotmail.com"));
    let payload = "MIME-Version: 1.0\r\nContent-Type: text/plain\r\n\r\nHello";
    let reply = command(&mut sb, &format!("MSG 3 A {}\r\n{payload}", payload.len())).await;
    assert_eq!(reply, "ACK 3\r\n");
    let mut echo_header = String::new();
    sb.read_line(&mut echo_header).await.unwrap();
    assert!(echo_header.starts_with("MSG echo@hotmail.com"));
    let mut echo = vec![0; payload.len()];
    sb.read_exact(&mut echo).await.unwrap();
    assert_eq!(echo, payload.as_bytes());
    drop(sb);
    drop(ns);
    drop(state);
    let _ = tokio::fs::remove_dir_all(dir).await;
}
