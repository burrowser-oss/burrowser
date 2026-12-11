// Without a profile proxy the kernel follows the system proxy, so the direct location lookup
// must too. Its own test binary: it sets the proxy environment variables for the whole process.
use std::sync::atomic::Ordering;
use std::time::Duration;

use burrowser_core::engine::geo::{current_route, lookup, system_proxy};
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;

mod support;
use support::{http_proxy, read_head};

#[tokio::test]
async fn the_direct_lookup_follows_the_system_proxy() {
    // A location service that answers anything.
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let geo = format!("http://{}/geo", l.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut s, _)) = l.accept().await {
            tokio::spawn(async move {
                read_head(&mut s).await;
                let body = r#"{"ip":"198.51.100.9","country":"JP","countryName":"Japan","city":"Tokyo","timezone":"Asia/Tokyo"}"#;
                let _ = s.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).as_bytes()).await;
            });
        }
    });

    let before = current_route(None);
    // The system proxy: here the environment variables (macOS and Windows settings are read the
    // same way by reqwest's system-proxy, and cannot be set from a test).
    let (port, passed) = http_proxy().await;
    let pw: String = url::form_urlencoded::byte_serialize(support::PW.as_bytes()).collect();
    let proxy = format!("http://me:{pw}@127.0.0.1:{port}");
    // SAFETY: this binary has a single test and sets the variables before any request.
    unsafe {
        for k in ["NO_PROXY", "no_proxy"] {
            std::env::remove_var(k);
        }
        std::env::set_var("HTTP_PROXY", &proxy);
        std::env::set_var("HTTPS_PROXY", &proxy);
    }

    let (exit, _) = lookup(None, &[geo], Duration::from_secs(5)).await.unwrap();
    assert_eq!(exit.ip, "198.51.100.9");
    assert_eq!(passed.load(Ordering::SeqCst), 1, "the lookup went through the system proxy");

    // Switching a system proxy on is a new route (looked up again), and the key has no password.
    assert_eq!(system_proxy().as_deref(), Some(format!("http://127.0.0.1:{port}").as_str()));
    let after = current_route(None);
    assert_ne!(before, after);
    assert!(after.ends_with(&format!("via http://127.0.0.1:{port}")) && !after.contains("me:"), "{after}");
}
