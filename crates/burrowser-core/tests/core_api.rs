// Core API without a kernel: identities, MCP lifecycle, open failures leave no session behind.
mod support;
use std::sync::Arc;

use burrowser_core::{Core, CoreConfig, CoreError, HandoffNotice, Notifier, StaticLicense};

struct NoNotes;

impl Notifier for NoNotes {
    fn notify(&self, _n: HandoffNotice) {}
}

async fn core(dir: &std::path::Path) -> Core {
    // SAFETY: only this test binary reads the variable, before any kernel lookup.
    unsafe { std::env::remove_var("BURROWSER_KERNEL") };
    let mut cfg = CoreConfig::new("t".repeat(64), Arc::new(StaticLicense("tok".into())));
    cfg.profiles_dir = dir.join("profiles");
    cfg.kernel_path = Some(dir.join("no-such-kernel"));
    cfg.mcp_port = 0;
    // No location service: launches use this computer's settings and touch no network.
    cfg.geo_endpoints = vec![];
    Core::start(cfg, Arc::new(NoNotes)).await.unwrap()
}

#[tokio::test]
async fn identities_crud_and_mcp_url() {
    let tmp = tempfile::tempdir().unwrap();
    let c = core(tmp.path()).await;
    assert!(c.mcp_url().starts_with("http://127.0.0.1:"));
    assert!(c.mcp_url().ends_with("/mcp"));
    let unauth = reqwest::Client::new().post(c.mcp_url()).body("{}").send().await.unwrap().status();
    assert_eq!(unauth, 401);

    let a = c.create_identity("Work").await.unwrap();
    c.rename_identity(&a.id, "Work 2").unwrap();
    assert_eq!(c.identities().unwrap()[0].name, "Work 2");
    c.delete_identity(&a.id).unwrap();
    assert!(c.identities().unwrap().is_empty());
    assert!(c.sessions().is_empty());
    assert_eq!(c.active_handoff(), None);
    assert_eq!(c.queued_handoffs(), 0);
    c.handoff_done();
    assert!(c.mcp_listening());
    c.shutdown().await;
    assert!(!c.mcp_listening());
    assert!(reqwest::Client::new().post(c.mcp_url()).send().await.is_err(), "server stopped");
}

#[tokio::test]
async fn open_with_a_missing_kernel_fails_cleanly() {
    let tmp = tempfile::tempdir().unwrap();
    let c = core(tmp.path()).await;
    let mut events = c.subscribe();
    // The UI path opens by id only: a name is not looked up and nothing is created.
    let e = c.open_identity("Alice").await.unwrap_err();
    assert!(matches!(e, CoreError::UnknownIdentity(_)), "{e}");
    assert!(c.identities().unwrap().is_empty());
    let alice = c.create_identity("Alice").await.unwrap();
    let e = c.open_identity(&alice.id).await.unwrap_err();
    assert!(matches!(e, CoreError::KernelNotFound(_)), "{e}");
    assert!(c.sessions().is_empty());
    // The identity and its persona exist; fp-config was written for the attempt.
    let ids = c.identities().unwrap();
    assert_eq!(ids.len(), 1);
    let dir = tmp.path().join("profiles").join(&ids[0].id);
    assert!(dir.join("persona.json").exists());
    assert!(dir.join("fp-config.json").exists());
    // A damaged persona is reported, not silently replaced; regenerating is explicit.
    std::fs::write(dir.join("persona.json"), b"{").unwrap();
    let e = c.open_identity(&alice.id).await.unwrap_err();
    assert!(matches!(e, CoreError::CorruptPersona(_)), "{e}");
    c.regenerate_persona(&alice.id).await.unwrap();
    assert!(matches!(c.open_identity(&alice.id).await, Err(CoreError::KernelNotFound(_))));
    assert!(events.try_recv().is_err(), "no SessionOpened");
    assert!(matches!(c.close_identity("nope").await, Err(CoreError::UnknownSession(_))));
    c.shutdown().await;
}

#[tokio::test]
async fn identity_detail_settings_clear_and_kernel_status_without_a_browser() {
    let tmp = tempfile::tempdir().unwrap();
    let c = core(tmp.path()).await;
    let a = c.create_identity("Alice").await.unwrap();
    let d = c.identity_detail(&a.id).await.unwrap();
    assert_eq!(d.info.name, "Alice");
    assert_eq!((d.proxy.clone(), d.start_url.clone(), d.disk_bytes), (None, None, 0));
    assert!(!d.sites_known && d.signed_in_sites.is_empty(), "not running: sites unknown");
    assert!(d.persona.hardware_concurrency > 0);
    let v = serde_json::to_value(&d).unwrap();
    for k in ["info", "persona", "proxy", "startUrl", "diskBytes", "signedInSites", "sitesKnown"] {
        assert!(v.get(k).is_some(), "missing {k} in {v}");
    }

    c.set_proxy(&a.id, Some(burrowser_core::ProxyConfig {
        scheme: burrowser_core::ProxyScheme::Http,
        host: "127.0.0.1".into(),
        port: 3128,
        username: None,
        password: None,
    }))
    .unwrap();
    c.set_start_url(&a.id, Some("https://example.com/".into())).unwrap();
    let ud = tmp.path().join("profiles").join(&a.id).join("user-data");
    std::fs::create_dir_all(&ud).unwrap();
    std::fs::write(ud.join("Cookies"), vec![1u8; 4096]).unwrap();
    let d = c.identity_detail(&a.id).await.unwrap();
    let px = d.proxy.unwrap();
    assert_eq!((px.host.as_str(), px.port, px.has_password), ("127.0.0.1", 3128, false));
    assert_eq!(d.start_url.as_deref(), Some("https://example.com/"));
    assert_eq!(d.disk_bytes, 4096);

    c.clear_browsing_data(&a.id).await.unwrap();
    assert_eq!(c.identity_detail(&a.id).await.unwrap().disk_bytes, 0);
    assert!(tmp.path().join("profiles").join(&a.id).join("identity.json").exists());
    assert!(matches!(c.clear_browsing_data("nobody").await, Err(CoreError::UnknownIdentity(_))));

    let k = c.kernel_status();
    assert!(!k.found);
    assert!(k.path.ends_with("no-such-kernel"));
    assert_eq!(k.supports_presence, None);

    // Window controls need a running session.
    assert!(matches!(c.show_window("nope").await, Err(CoreError::UnknownSession(_))));
    assert!(matches!(c.tuck_away("nope").await, Err(CoreError::UnknownSession(_))));
    assert!(matches!(c.thumbnail("nope", 320).await, Err(CoreError::UnknownSession(_))));
    // With a proxy and no location service the browser is not opened at all.
    assert!(matches!(c.open_identity_for_person(&a.id).await, Err(CoreError::GeoLookupFailed(_))));
    c.shutdown().await;
}

#[tokio::test]
async fn a_broken_proxy_stops_the_launch_and_looking_creates_nothing() {
    let tmp = tempfile::tempdir().unwrap();
    let c = core(tmp.path()).await;
    let a = c.create_identity("Alice").await.unwrap();
    let dir = tmp.path().join("profiles").join(&a.id);

    // The fingerprint is made with the profile; identity_detail does not create persona.json
    // for one that has none yet (made by an agent, never opened).
    assert!(dir.join("persona.json").exists());
    std::fs::remove_file(dir.join("persona.json")).unwrap();
    c.identity_detail(&a.id).await.unwrap();
    assert!(!dir.join("persona.json").exists());

    // A proxy edited into identity.json by hand that is not valid: refused before any launch
    // (the kernel is missing here, so getting InvalidInput means nothing was started).
    let meta = dir.join("identity.json");
    let mut v: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(&meta).unwrap()).unwrap();
    v["proxy"] = serde_json::json!({ "scheme": "socks5", "host": "%31.2.3.4", "port": 1080 });
    std::fs::write(&meta, v.to_string()).unwrap();
    assert!(matches!(c.open_identity(&a.id).await, Err(CoreError::InvalidInput(_))));
    v["proxy"] = serde_json::json!({ "scheme": "socks5", "host": "10.0.0.2", "port": 1080 });
    v["startUrl"] = serde_json::json!("javascript:alert(1)");
    std::fs::write(&meta, v.to_string()).unwrap();
    assert!(matches!(c.open_identity(&a.id).await, Err(CoreError::InvalidInput(_))));
    assert!(c.sessions().is_empty());
    c.shutdown().await;
}

#[tokio::test]
async fn leftovers_of_an_interrupted_clear_are_removed_at_startup() {
    let tmp = tempfile::tempdir().unwrap();
    let c = core(tmp.path()).await;
    let a = c.create_identity("Alice").await.unwrap();
    c.shutdown().await;
    let left = tmp.path().join("profiles").join(&a.id).join("user-data.clearing-123/Default");
    std::fs::create_dir_all(&left).unwrap();
    std::fs::write(left.join("Cookies"), b"x").unwrap();
    let c = core(tmp.path()).await;
    for _ in 0..50 {
        if !left.exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    assert!(!tmp.path().join("profiles").join(&a.id).join("user-data.clearing-123").exists());
    assert_eq!(c.identities().unwrap().len(), 1);
    c.shutdown().await;
}

#[cfg(unix)]
#[tokio::test]
async fn the_startup_sweep_goes_on_past_an_identity_it_cannot_clean() {
    use std::os::unix::fs::PermissionsExt;
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } == 0 {
        eprintln!("running as root, which ignores folder permissions; skipped");
        return;
    }
    let tmp = tempfile::tempdir().unwrap();
    let c = core(tmp.path()).await;
    let a = c.create_identity("Alice").await.unwrap();
    let b = c.create_identity("Bob").await.unwrap();
    c.shutdown().await;
    let root = tmp.path().join("profiles");
    // Alice's leftover cannot be removed (its parent is read-only); Bob's can.
    let stuck = root.join(&a.id).join("user-data.clearing-1/x");
    std::fs::create_dir_all(&stuck).unwrap();
    std::fs::set_permissions(root.join(&a.id).join("user-data.clearing-1"), std::fs::Permissions::from_mode(0o500)).unwrap();
    std::fs::create_dir_all(root.join(&b.id).join("user-data.clearing-2/y")).unwrap();
    let c = core(tmp.path()).await;
    let mut events = c.subscribe();
    let mut warned = false;
    for _ in 0..100 {
        while let Ok(e) = events.try_recv() {
            if let burrowser_core::CoreEvent::Log { level: burrowser_core::LogLevel::Warn, message } = e {
                warned |= message.contains(&a.id);
            }
        }
        if warned && !root.join(&b.id).join("user-data.clearing-2").exists() {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    std::fs::set_permissions(root.join(&a.id).join("user-data.clearing-1"), std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(!root.join(&b.id).join("user-data.clearing-2").exists(), "Bob's leftover is gone");
    assert!(warned, "Alice's failure is logged");
    c.shutdown().await;
}

#[tokio::test]
async fn groups_and_run_tokens_through_the_core() {
    use rmcp::model::CallToolRequestParams;
    use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
    use rmcp::transport::StreamableHttpClientTransport;
    use rmcp::ServiceExt;

    let tmp = tempfile::tempdir().unwrap();
    let c = core(tmp.path()).await;
    let work = c.create_identity("Work").await.unwrap();
    let shop = c.create_identity("Shop").await.unwrap();
    c.create_identity("Personal").await.unwrap();
    let w = c.set_groups(&work.id, &["Jobs".into(), "jobs".into()]).unwrap();
    assert_eq!(w.groups, ["Jobs"]);
    c.set_groups(&shop.id, &["Home".into()]).unwrap();
    assert_eq!(c.groups().unwrap(), ["Home", "Jobs"]);

    let token = "r".repeat(64);
    c.register_run_token(&token, vec![work.id.clone(), shop.id.clone()]);
    support::tls();
    let transport =
        StreamableHttpClientTransport::from_config(StreamableHttpClientTransportConfig::with_uri(c.mcp_url()).auth_header(token.clone()));
    let client = ().serve(transport).await.unwrap();
    let r = client.call_tool(CallToolRequestParams::new("list_profiles")).await.unwrap();
    let v: serde_json::Value = serde_json::from_str(&r.content[0].as_text().unwrap().text).unwrap();
    let mut names: Vec<&str> = v["profiles"].as_array().unwrap().iter().map(|i| i["name"].as_str().unwrap()).collect();
    // identities created in the same millisecond have no defined order
    names.sort();
    assert_eq!(names, ["Shop", "Work"]);
    let mut p = CallToolRequestParams::new("open_profile");
    p.arguments = serde_json::json!({ "profile": "Personal" }).as_object().cloned();
    let r = client.call_tool(p).await.unwrap();
    assert_eq!(r.is_error, Some(true));
    let msg = &r.content[0].as_text().unwrap().text;
    assert!(msg.contains(r#"It may only use: "Work", "Shop""#) || msg.contains(r#"It may only use: "Shop", "Work""#), "{msg}");
    let _ = client.cancel().await;

    c.revoke_run_token(&token);
    let status = reqwest::Client::new()
        .post(c.mcp_url())
        .header("authorization", format!("Bearer {token}"))
        .body("{}")
        .send()
        .await
        .unwrap()
        .status();
    assert_eq!(status, 401);
    c.shutdown().await;
}

#[tokio::test]
async fn a_scoped_open_goes_by_id_and_never_creates_or_touches_other_identities() {
    use rmcp::model::CallToolRequestParams;
    use rmcp::transport::streamable_http_client::StreamableHttpClientTransportConfig;
    use rmcp::transport::StreamableHttpClientTransport;
    use rmcp::ServiceExt;

    let tmp = tempfile::tempdir().unwrap();
    let c = core(tmp.path()).await;
    let first = c.create_identity("Shop").await.unwrap();
    let second = c.create_identity("Shop").await.unwrap();
    assert_eq!((first.id.as_str(), second.id.as_str()), ("shop", "shop-2"));
    let token = "s".repeat(64);
    c.register_run_token(&token, vec![second.id.clone()]);
    support::tls();
    let transport =
        StreamableHttpClientTransport::from_config(StreamableHttpClientTransportConfig::with_uri(c.mcp_url()).auth_header(token.clone()));
    let client = ().serve(transport).await.unwrap();
    let open = |who: &str| {
        let mut p = CallToolRequestParams::new("open_profile");
        p.arguments = serde_json::json!({ "profile": who }).as_object().cloned();
        p
    };
    // no kernel here: the open fails at launch, after the identity's fp-config was written
    let r = client.call_tool(open("Shop")).await.unwrap();
    assert_eq!(r.is_error, Some(true));
    let profiles = tmp.path().join("profiles");
    assert!(profiles.join("shop-2/fp-config.json").exists(), "the Shop in scope was opened");
    assert!(!profiles.join("shop/fp-config.json").exists(), "the other Shop was not touched");
    // an unknown name creates nothing
    let r = client.call_tool(open("Brand new")).await.unwrap();
    assert!(r.content[0].as_text().unwrap().text.contains(r#"It may only use: "Shop" (id "shop-2")"#));
    assert_eq!(c.identities().unwrap().len(), 2);
    assert!(c.sessions().is_empty());
    let _ = client.cancel().await;
    c.shutdown().await;
}

#[tokio::test]
async fn create_identity_with_settings_keeps_the_password_in_the_secret_store() {
    use burrowser_core::{Device, ProfileInit, ProxyConfig, ProxyScheme};
    let tmp = tempfile::tempdir().unwrap();
    let c = core(tmp.path()).await;
    let proxy = ProxyConfig { scheme: ProxyScheme::Http, host: "proxy.example".into(), port: 8080, username: Some("me".into()), password: Some("pw".into()) };
    let init = ProfileInit { name: "Work".into(), device: Device::Host, proxy: Some(proxy), start_url: Some("https://example.com".into()), groups: vec!["Jobs".into()] };
    let a = c.create_identity(init).await.unwrap();
    assert_eq!(a.groups, vec!["Jobs".to_string()]);
    let d = c.identity_detail(&a.id).await.unwrap();
    let p = d.proxy.unwrap();
    assert_eq!((p.host.as_str(), p.username.as_deref(), p.has_password), ("proxy.example", Some("me"), true));
    assert_eq!(d.start_url.as_deref(), Some("https://example.com/"));
    assert_eq!(c.proxy_password(&a.id).unwrap().as_deref(), Some("pw"));
    // A refused setting creates nothing.
    let bad = ProfileInit { start_url: Some("nope".into()), ..ProfileInit::named("Shop") };
    assert!(matches!(c.create_identity(bad).await, Err(CoreError::InvalidInput(_))));
    assert_eq!(c.identities().unwrap().len(), 1);
    c.shutdown().await;
}
