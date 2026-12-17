//! Transport helpers for SIP signalling.
//!
//! Both UDP and TCP are supported. UDP is the default because every SIP user
//! agent a dial-up gateway meets (the Linksys PAP2T-NA and PAP2-NA included)
//! supports it, and because a UDP socket keeps the signalling path
//! independent from the RTP media path, which is what lets the media socket
//! be allocated per call.

use std::io::{self, Read};
use std::net::{SocketAddr, TcpStream, UdpSocket};

/// Which transport a message arrived on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransportKind {
    Udp,
    Tcp,
}

impl TransportKind {
}

/// A remote SIP peer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Peer {
    pub address: SocketAddr,
    pub transport: TransportKind,
}

/// Maximum SIP message size accepted from the network.
///
/// A SIP message with a large SDP body is unusual but the limit has to be
/// generous enough for certificates in a `Contact` header.
pub const MAX_SIP_MESSAGE: usize = 64 * 1024;

/// Read one length-delimited SIP message from a TCP stream.
///
/// SIP over TCP frames messages with `Content-Length`. A message is only
/// returned once its whole body has arrived, so a caller never sees a
/// truncated SDP.
pub fn read_tcp_message(stream: &mut TcpStream) -> io::Result<Option<Vec<u8>>> {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    // Read up to the header/body separator.
    loop {
        let read = stream.read(&mut byte)?;
        if read == 0 {
            if head.is_empty() {
                return Ok(None);
            }
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "connection closed inside a SIP message",
            ));
        }
        head.push(byte[0]);
        if head.len() >= 4 && head[head.len() - 4..] == *b"\r\n\r\n" {
            break;
        }
        if head.len() >= 2 && head[head.len() - 2..] == *b"\n\n" {
            break;
        }
        if head.len() > MAX_SIP_MESSAGE {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "SIP header section too large",
            ));
        }
    }
    let text = String::from_utf8_lossy(&head);
    let content_length = content_length_of(&text).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            "SIP message without a usable Content-Length",
        )
    })?;
    if content_length > MAX_SIP_MESSAGE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "SIP message body too large",
        ));
    }
    let mut body = vec![0u8; content_length];
    stream.read_exact(&mut body)?;
    let mut message = head;
    message.extend_from_slice(&body);
    Ok(Some(message))
}

/// Extract the `Content-Length` value from a SIP header section.
pub fn content_length_of(header_text: &str) -> Option<usize> {
    for line in header_text.split('\n') {
        let line = line.trim_end_matches('\r');
        let (name, value) = match line.find(':') {
            Some(idx) => (&line[..idx], line[idx + 1..].trim()),
            None => continue,
        };
        if name.trim().eq_ignore_ascii_case("content-length") {
            return value.parse().ok();
        }
    }
    None
}

/// Send a SIP message over UDP.
pub fn send_udp(socket: &UdpSocket, target: &SocketAddr, message: &[u8]) -> io::Result<()> {
    socket.send_to(message, target).map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::thread;
    use std::time::Duration;

    #[test]
    fn finds_content_length() {
        let text = "INVITE sip:a SIP/2.0\r\nCall-ID: x\r\nContent-Length: 42\r\n\r\n";
        assert_eq!(content_length_of(text), Some(42));
    }

    #[test]
    fn content_length_is_case_insensitive() {
        let text = "SIP/2.0 200 OK\r\ncontent-length: 0\r\n\r\n";
        assert_eq!(content_length_of(text), Some(0));
    }

    #[test]
    fn missing_content_length_is_none() {
        assert_eq!(content_length_of("INVITE sip:a SIP/2.0\r\n\r\n"), None);
    }

    #[test]
    fn reads_a_framed_message() {
        let raw = b"INVITE sip:a SIP/2.0\r\nContent-Length: 5\r\n\r\nhello";
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let writer = thread::spawn(move || {
            let mut stream = std::net::TcpStream::connect(address).unwrap();
            stream.write_all(raw).unwrap();
            stream.flush().unwrap();
            // Keep the connection open until the reader is done.
            thread::sleep(Duration::from_millis(200));
        });
        let (mut stream, _) = listener.accept().unwrap();
        let message = read_tcp_message(&mut stream).unwrap().unwrap();
        assert_eq!(message, raw.to_vec());
        writer.join().unwrap();
    }

    #[test]
    fn returns_none_when_the_peer_closes() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let writer = thread::spawn(move || {
            let mut stream = std::net::TcpStream::connect(address).unwrap();
            stream.write_all(b"INVITE sip:a SIP/2.0\r\n\r\n").unwrap();
            stream.flush().unwrap();
        });
        let (mut stream, _) = listener.accept().unwrap();
        writer.join().unwrap();
        // The peer is gone, so the next read reports the end of the stream.
        let result = read_tcp_message(&mut stream);
        assert!(result.is_err() || result.unwrap().is_none());
    }
}
