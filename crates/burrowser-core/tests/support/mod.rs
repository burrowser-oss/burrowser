// Local stand-ins shared by the proxy and exit-location tests: an HTTP proxy and a SOCKS5
// proxy that want `me:<PW>`, a proxy that never answers, and a closed port. Nothing here
// touches the network.
#![allow(dead_code)]
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

/// Has every character a password may have and the kernel's parser must cope with: ':' (split
/// on the first one) and '@' (split on the last one).
pub const PW: &str = "s3cr:et@pw!";

pub async fn read_head(s: &mut TcpStream) -> String {
    let mut buf = Vec::new();
    let mut b = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") {
        match s.read(&mut b).await {
            Ok(1) => buf.push(b[0]),
            _ => break,
        }
    }
    String::from_utf8_lossy(&buf).into_owned()
}

/// An HTTP proxy that wants Basic `me:<PW>`: CONNECT tunnels and absolute-form requests.
/// Counts the requests it let through.
pub async fn http_proxy() -> (u16, Arc<AtomicUsize>) {
    use base64::Engine;
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let passed = Arc::new(AtomicUsize::new(0));
    let count = passed.clone();
    let want = format!("Basic {}", base64::engine::general_purpose::STANDARD.encode(format!("me:{PW}")));
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = l.accept().await else { return };
            let (want, count) = (want.clone(), count.clone());
            tokio::spawn(async move {
                let head = read_head(&mut s).await;
                let auth = head
                    .lines()
                    .find_map(|l| l.split_once(':').filter(|(k, _)| k.eq_ignore_ascii_case("proxy-authorization")).map(|(_, v)| v.trim().to_string()));
                if auth.as_deref() != Some(want.as_str()) {
                    let _ = s.write_all(b"HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=\"t\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
                    return;
                }
                count.fetch_add(1, Ordering::SeqCst);
                let mut first = head.lines().next().unwrap_or("").split_whitespace();
                let (method, target) = (first.next().unwrap_or("").to_string(), first.next().unwrap_or("").to_string());
                // Like real proxies, a destination it cannot reach is a 502, not a dropped line.
                const BAD_GATEWAY: &[u8] = b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                if method == "CONNECT" {
                    let Ok(mut up) = TcpStream::connect(&target).await else {
                        let _ = s.write_all(BAD_GATEWAY).await;
                        return;
                    };
                    let _ = s.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n").await;
                    let _ = tokio::io::copy_bidirectional(&mut s, &mut up).await;
                    return;
                }
                let u = url::Url::parse(&target).unwrap();
                let Ok(mut up) = TcpStream::connect((u.host_str().unwrap(), u.port_or_known_default().unwrap())).await else {
                    let _ = s.write_all(BAD_GATEWAY).await;
                    return;
                };
                let rest: String = head.lines().skip(1).filter(|l| !l.to_ascii_lowercase().starts_with("proxy-")).map(|l| format!("{l}\r\n")).collect();
                let _ = up.write_all(format!("{method} {} HTTP/1.1\r\n{rest}", u.path()).as_bytes()).await;
                let _ = tokio::io::copy_bidirectional(&mut s, &mut up).await;
            });
        }
    });
    (port, passed)
}

/// A SOCKS5 proxy that only offers RFC 1929 user/password and wants `me:<PW>`.
pub async fn socks5_proxy() -> (u16, Arc<AtomicUsize>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let passed = Arc::new(AtomicUsize::new(0));
    let count = passed.clone();
    tokio::spawn(async move {
        loop {
            let Ok((s, _)) = l.accept().await else { return };
            let count = count.clone();
            tokio::spawn(async move {
                let _ = socks5_session(s, count).await;
            });
        }
    });
    (port, passed)
}

pub async fn socks5_session(mut s: TcpStream, count: Arc<AtomicUsize>) -> std::io::Result<()> {
    let mut hdr = [0u8; 2];
    s.read_exact(&mut hdr).await?;
    let mut methods = vec![0u8; hdr[1] as usize];
    s.read_exact(&mut methods).await?;
    if !methods.contains(&2) {
        return s.write_all(&[5, 0xff]).await;
    }
    s.write_all(&[5, 2]).await?;
    let mut ver = [0u8; 2];
    s.read_exact(&mut ver).await?;
    let mut user = vec![0u8; ver[1] as usize];
    s.read_exact(&mut user).await?;
    let mut plen = [0u8; 1];
    s.read_exact(&mut plen).await?;
    let mut pass = vec![0u8; plen[0] as usize];
    s.read_exact(&mut pass).await?;
    if user != b"me" || pass != PW.as_bytes() {
        return s.write_all(&[1, 1]).await;
    }
    s.write_all(&[1, 0]).await?;
    let mut req = [0u8; 4];
    s.read_exact(&mut req).await?;
    let host = match req[3] {
        1 => {
            let mut a = [0u8; 4];
            s.read_exact(&mut a).await?;
            std::net::Ipv4Addr::from(a).to_string()
        }
        3 => {
            let mut n = [0u8; 1];
            s.read_exact(&mut n).await?;
            let mut d = vec![0u8; n[0] as usize];
            s.read_exact(&mut d).await?;
            String::from_utf8_lossy(&d).into_owned()
        }
        _ => return Ok(()),
    };
    let mut pb = [0u8; 2];
    s.read_exact(&mut pb).await?;
    // Like real proxies, a destination it cannot reach gets reply 5 (connection refused).
    let Ok(mut up) = TcpStream::connect((host.as_str(), u16::from_be_bytes(pb))).await else {
        return s.write_all(&[5, 5, 0, 1, 0, 0, 0, 0, 0, 0]).await;
    };
    count.fetch_add(1, Ordering::SeqCst);
    s.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await?;
    tokio::io::copy_bidirectional(&mut s, &mut up).await.map(|_| ())
}

/// Accepts connections and never answers.
pub async fn silent_proxy() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        let mut held = vec![];
        while let Ok((s, _)) = l.accept().await {
            held.push(s);
        }
    });
    port
}

pub async fn closed_port() -> u16 {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    l.local_addr().unwrap().port()
}

/// Installs rustls' ring provider for this test process. In a workspace build another crate turns
/// on reqwest 0.13's `rustls-no-provider`, so the MCP test client (rmcp, reqwest 0.13) needs a
/// process-wide provider; the app's own clients configure theirs and are not affected.
/// Ring, like the app's own reqwest 0.12 clients (rustls deprecates it only for lacking post-quantum key
/// exchange, which these loopback tests do not need).
#[allow(deprecated)]
pub fn tls() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}
