// Where a profile's device came from is kept and shown; Mac is offered only on a Mac; the
// device library's answer is size-capped.
use std::sync::Arc;

use burrowser_core::engine::devices::{DeviceError, DeviceLibrary, DeviceOs, DeviceSource, DeviceSources, LibraryAccount};
use burrowser_core::engine::persona::{device_allowed, device_choices_for, HostOs};
use burrowser_core::{Core, CoreConfig, CoreError, Device, DeviceOrigin, HandoffNotice, Notifier, ProfileInit, StaticLicense};

struct NoNotes;

impl Notifier for NoNotes {
    fn notify(&self, _n: HandoffNotice) {}
}

async fn core(dir: &std::path::Path) -> Core {
    core_with(dir, |_| {}).await
}

async fn core_with(dir: &std::path::Path, f: impl FnOnce(&mut CoreConfig)) -> Core {
    // SAFETY: only this test binary reads the variable, before any kernel lookup.
    unsafe { std::env::remove_var("BURROWSER_KERNEL") };
    let mut cfg = CoreConfig::new("t".repeat(64), Arc::new(StaticLicense("tok".into())));
    cfg.profiles_dir = dir.join("profiles");
    cfg.kernel_path = Some(dir.join("no-such-kernel"));
    cfg.mcp_port = 0;
    cfg.geo_endpoints = vec![];
    f(&mut cfg);
    Core::start(cfg, Arc::new(NoNotes)).await.unwrap()
}

#[tokio::test]
async fn the_device_origin_is_kept_and_shown() {
    let tmp = tempfile::tempdir().unwrap();
    let c = core_with(tmp.path(), |cfg| {
        // Signed out: the library is there but has no account to ask with.
        let library = DeviceLibrary::new(Arc::new(|| None));
        cfg.devices = Arc::new(DeviceSources { library: Some(Arc::new(library)), ..Default::default() });
    })
    .await;
    // Signed out: a generated Windows PC, said so, and logged.
    let mut logs = c.subscribe();
    let w = c.create_identity(ProfileInit { device: Device::Windows, ..ProfileInit::from("Win") }).await.unwrap();
    let raw: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(tmp.path().join("profiles").join(&w.id).join("persona.json")).unwrap()).unwrap();
    assert_eq!(raw["deviceOrigin"], "generated");
    let p = c.identity_detail(&w.id).await.unwrap().persona;
    assert_eq!((p.device_id, p.device_origin), (Device::Windows, Some(DeviceOrigin::Generated)));
    let mut said = String::new();
    while let Ok(e) = logs.try_recv() {
        said.push_str(&format!("{e:?}"));
    }
    assert!(said.contains("generated Windows PC") && said.contains("not signed in"), "{said}");

    let h = c.create_identity("Home").await.unwrap();
    let p = c.identity_detail(&h.id).await.unwrap().persona;
    assert_eq!((p.device_id, p.device_origin), (Device::Host, None));
}

#[test]
fn mac_is_offered_only_on_a_mac() {
    assert_eq!(device_choices_for(HostOs::Mac, true), vec![Device::Host, Device::Windows, Device::Mac, Device::Android]);
    assert_eq!(device_choices_for(HostOs::Windows, true), vec![Device::Host, Device::Windows, Device::Android]);
    assert_eq!(device_choices_for(HostOs::Linux, false), vec![Device::Host, Device::Windows]);
    device_allowed(Device::Mac, HostOs::Mac, false).unwrap();
    for host in [HostOs::Windows, HostOs::Linux] {
        let e = device_allowed(Device::Mac, host, true).unwrap_err();
        assert!(matches!(&e, CoreError::DeviceUnavailable(m) if m.contains("only on a Mac")), "{e}");
        device_allowed(Device::Windows, host, false).unwrap();
    }
    assert!(device_allowed(Device::Android, HostOs::Mac, false).is_err());
}

#[tokio::test]
async fn this_computer_gets_the_mac_rule() {
    let tmp = tempfile::tempdir().unwrap();
    let c = core(tmp.path()).await;
    let mac = ProfileInit { device: Device::Mac, ..ProfileInit::from("Mac") };
    if cfg!(target_os = "macos") {
        assert!(c.device_choices().contains(&Device::Mac));
        c.create_identity(mac).await.unwrap();
    } else {
        assert!(!c.device_choices().contains(&Device::Mac));
        assert!(matches!(c.create_identity(mac).await, Err(CoreError::DeviceUnavailable(_))));
        assert!(c.identities().unwrap().is_empty(), "a refused profile was created");
    }
}

#[tokio::test]
async fn a_huge_library_answer_is_refused() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf).await;
            // No Content-Length: the size is only known by reading.
            let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nConnection: close\r\n\r\n{\"device\":{\"pad\":\"").await;
            let chunk = vec![b'a'; 64 * 1024];
            for _ in 0..20 {
                if s.write_all(&chunk).await.is_err() {
                    break;
                }
            }
            let _ = s.write_all(b"\"}}").await;
        }
    });
    let lib = DeviceLibrary::new(Arc::new(move || Some(LibraryAccount { server: base.clone(), key: "k".into() })));
    match lib.pick(DeviceOs::Windows).await {
        Err(DeviceError::Failed(m)) => assert!(m.contains("too large"), "{m}"),
        other => panic!("{other:?}"),
    }
}

/// A library that answers every pick with `row`.
async fn library_answering(row: serde_json::Value) -> DeviceSources {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    let body = serde_json::json!({ "device": row }).to_string();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf).await;
            let head = format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len());
            let _ = s.write_all(head.as_bytes()).await;
            let _ = s.write_all(body.as_bytes()).await;
        }
    });
    let library = DeviceLibrary::new(Arc::new(move || Some(LibraryAccount { server: base.clone(), key: "k".into() })));
    DeviceSources { library: Some(Arc::new(library)), ..Default::default() }
}

#[tokio::test]
async fn a_refused_row_falls_to_the_next_source() {
    use burrowser_core::engine::devices::builtin_devices;
    use burrowser_core::engine::persona::persona_for_device;
    // An Android row claiming Win32: refused, so the built-in table is used.
    let mut bad = serde_json::to_value(&builtin_devices()[0]).unwrap();
    bad["navigator"]["platform"] = serde_json::json!("Win32");
    let sources = library_answering(bad).await;
    let (p, why) = persona_for_device(Device::Android, HostOs::Mac, 158, &sources).await.unwrap();
    assert_eq!(p.device_origin, Some(DeviceOrigin::BuiltIn));
    assert!(matches!(why, Some(DeviceError::Rejected(_))), "{why:?}");

    // A Windows row whose UA can't follow the kernel: refused, so a generated PC.
    let mut win: serde_json::Value = serde_json::from_str(&std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/persona/windows-row.json")).unwrap()).unwrap();
    let sources = library_answering(win.clone()).await;
    let (p, why) = persona_for_device(Device::Windows, HostOs::Mac, 158, &sources).await.unwrap();
    assert_eq!((p.device_origin, why), (Some(DeviceOrigin::Library), None));
    win["ua"] = serde_json::json!("Mozilla/5.0 (Windows NT 10.0; Win64; x64) Gecko/20100101 Firefox/140.0");
    let sources = library_answering(win).await;
    let (p, why) = persona_for_device(Device::Windows, HostOs::Mac, 158, &sources).await.unwrap();
    assert_eq!(p.device_origin, Some(DeviceOrigin::Generated));
    assert!(matches!(why, Some(DeviceError::Rejected(_))), "{why:?}");
}
