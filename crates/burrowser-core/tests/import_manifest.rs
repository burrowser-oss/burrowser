// Parsing a profile file manifest (manifest.json of a .fpprofile) into Burrowser settings. Pure:
// no zip, no disk.
use burrowser_core::engine::import::{parse_manifest, parse_proxy_url};
use burrowser_core::{CoreError, Device, ProxyScheme};
use serde_json::{json, Value};

fn desktop_persona() -> Value {
    json!({
        "seed": "aaaaaaaaaaaaaaaa",
        "canvas_seed": "bbbbbbbbbbbbbbbb",
        "audio_seed": "cccccccccccccccc",
        "domrect_seed": "dddddddddddddddd",
        "chrome_major": 140,
        "ua": "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/140.0.0.0 Safari/537.36",
        "hardware_concurrency": 12,
        "device_memory": 8,
        "screen_w": 1920,
        "screen_h": 1080,
        "device_pixel_ratio": 1.25,
        "gpu_vendor": "Google Inc. (NVIDIA)",
        "gpu_renderer": "ANGLE (NVIDIA, NVIDIA GeForce RTX 3060 Direct3D11 vs_5_0 ps_5_0, D3D11-31.0.15.3699)",
        "languages": ["de-DE", "de"],
        "timezone": "Europe/Berlin",
        "captured": { "platform": "Win32", "max_touch_points": 0, "fonts": ["Arial"], "ua_mobile": false }
    })
}

fn manifest_with(persona: Value) -> Value {
    json!({ "format": "fp-launcher-profile", "version": 1, "profile": { "name": "  Shop  ", "persona": persona } })
}

fn bytes(v: &Value) -> Vec<u8> {
    serde_json::to_vec(v).unwrap()
}

fn invalid(r: Result<burrowser_core::engine::import::ImportedProfile, CoreError>) -> String {
    match r {
        Err(CoreError::InvalidInput(m)) => m,
        Err(e) => panic!("wrong error: {e:?}"),
        Ok(_) => panic!("expected a refusal"),
    }
}

#[test]
fn desktop_windows_manifest_keeps_seeds() {
    let got = parse_manifest(&bytes(&manifest_with(desktop_persona())), "155").unwrap();
    let p = &got.persona;
    assert_eq!(got.init.device, Device::Windows);
    assert_eq!(got.init.name, "Shop");
    assert_eq!((p.seed.as_str(), p.canvas_seed.as_str()), ("aaaaaaaaaaaaaaaa", "bbbbbbbbbbbbbbbb"));
    assert_eq!((p.audio_seed.as_str(), p.domrect_seed.as_str()), ("cccccccccccccccc", "dddddddddddddddd"));
    assert_eq!(p.screen_w, 1920.0);
    assert_eq!(p.hardware_concurrency, 12.0);
    assert!(p.gpu_renderer.contains("RTX 3060"));
    assert_eq!(p.languages, vec!["de-DE".to_string(), "de".to_string()]);
    assert_eq!(p.languages_pending, None);
    assert_eq!(p.timezone, "Europe/Berlin");
    assert_eq!(p.chrome_major, 155);
    assert!(p.ua.contains("Chrome/155"), "{}", p.ua);
    let c = p.captured.as_ref().unwrap();
    assert_eq!(c.platform.as_deref(), Some("Win32"));
    assert_eq!(c.max_touch_points, Some(0.0));
    assert_eq!(c.fonts.as_deref(), Some(&["Arial".to_string()][..]));
    assert_eq!(c.ua_mobile, Some(false));
}

#[test]
fn mac_manifest_maps_to_mac_device() {
    let mut persona = desktop_persona();
    persona["os"] = json!("macos");
    let got = parse_manifest(&bytes(&manifest_with(persona)), "155").unwrap();
    assert_eq!(got.init.device, Device::Mac);
    assert_eq!(got.persona.seed, "aaaaaaaaaaaaaaaa");
}

#[test]
fn android_manifest_maps_to_android_device() {
    let mut persona = desktop_persona();
    persona["device_type"] = json!("android");
    persona["android_model"] = json!("Pixel 9");
    persona["android_os_major"] = json!(15);
    let got = parse_manifest(&bytes(&manifest_with(persona)), "155").unwrap();
    assert_eq!(got.init.device, Device::Android);
    assert_eq!(got.persona.android_model.as_deref(), Some("Pixel 9"));
    assert_eq!(got.persona.android_os_major, Some(15));
    assert_eq!(got.persona.seed, "aaaaaaaaaaaaaaaa");
    // Nothing of the generated base device leaks: the file carries no WebGPU capture.
    assert!(got.persona.captured_webgpu.is_none());
}

#[test]
fn values_absent_from_the_file_are_not_filled_from_the_generated_base() {
    let mut persona = desktop_persona();
    persona.as_object_mut().unwrap().remove("captured");
    let got = parse_manifest(&bytes(&manifest_with(persona)), "155").unwrap();
    assert!(got.persona.captured_webgl.is_none());
    assert!(got.persona.captured_webgpu.is_none());
    assert!(got.persona.captured.is_none());
    assert!(got.persona.android_model.is_none());
    let mut android = desktop_persona();
    android["device_type"] = json!("android");
    let got = parse_manifest(&bytes(&manifest_with(android)), "155").unwrap();
    assert!(got.persona.captured_webgl.is_none());
    assert!(got.persona.android_model.is_none());
    assert!(got.persona.android_os_major.is_none());
}

#[test]
fn proxy_with_credentials_parses() {
    let p = parse_proxy_url("socks5://u%40x:p%3Ab@1.2.3.4:1080").unwrap().unwrap();
    assert_eq!(p.scheme, ProxyScheme::Socks5);
    assert_eq!((p.host.as_str(), p.port), ("1.2.3.4", 1080));
    assert_eq!(p.username.as_deref(), Some("u@x"));
    assert_eq!(p.password.as_deref(), Some("p:b"));
    assert_eq!(parse_proxy_url("socks5h://1.2.3.4:1080").unwrap().unwrap().scheme, ProxyScheme::Socks5);
    assert_eq!(parse_proxy_url("https://proxy.example.com:443").unwrap().unwrap().scheme, ProxyScheme::Https);
    assert!(parse_proxy_url("  ").unwrap().is_none());
}

#[test]
fn proxy_in_manifest_reaches_init() {
    let mut m = manifest_with(desktop_persona());
    m["profile"]["proxy"] = json!({ "raw": "http://1.2.3.4:8080" });
    let got = parse_manifest(&bytes(&m), "155").unwrap();
    assert_eq!(got.init.proxy.unwrap().port, 8080);
}

#[test]
fn ssh_proxy_is_refused() {
    let m = parse_proxy_url("ssh://1.2.3.4:22").unwrap_err();
    assert!(matches!(&m, CoreError::InvalidInput(s) if s == "this profile's proxy (ssh) is not supported; the profile was not imported"), "{m:?}");
    let mut man = manifest_with(desktop_persona());
    man["profile"]["proxy"] = json!({ "raw": "ssh://1.2.3.4:22" });
    assert!(invalid(parse_manifest(&bytes(&man), "155")).contains("(ssh)"));
}

#[test]
fn bom_is_accepted() {
    let mut b = vec![0xEF, 0xBB, 0xBF];
    b.extend(bytes(&manifest_with(desktop_persona())));
    assert!(parse_manifest(&b, "155").is_ok());
}

#[test]
fn not_json_is_refused() {
    assert_eq!(invalid(parse_manifest(b"nope", "155")), "this is not a profile file: manifest.json is not valid JSON");
}

#[test]
fn wrong_format_is_refused() {
    let mut m = manifest_with(desktop_persona());
    m["format"] = json!("something-else");
    assert_eq!(invalid(parse_manifest(&bytes(&m), "155")), "unsupported profile file format: something-else");
}

#[test]
fn newer_version_is_refused() {
    let mut m = manifest_with(desktop_persona());
    m["version"] = json!(3);
    assert_eq!(
        invalid(parse_manifest(&bytes(&m), "155")),
        "this profile file was made by a newer app (format v3); update Burrowser to import it"
    );
    m["version"] = json!(2);
    assert!(parse_manifest(&bytes(&m), "155").is_ok());
}

#[test]
fn missing_persona_is_refused() {
    let m = json!({ "format": "fp-launcher-profile", "version": 1, "profile": { "name": "x" } });
    assert_eq!(invalid(parse_manifest(&bytes(&m), "155")), "this profile file has no fingerprint");
    let m = manifest_with(json!({ "ua": "x", "screen_w": 1000 }));
    assert_eq!(invalid(parse_manifest(&bytes(&m), "155")), "this profile file has no fingerprint");
}

#[test]
fn group_and_tags_become_groups() {
    let mut m = manifest_with(desktop_persona());
    m["app"] = json!({ "group": "Shop", "tags": ["a", "Shop", "b"] });
    let got = parse_manifest(&bytes(&m), "155").unwrap();
    assert_eq!(got.init.groups, vec!["Shop", "a", "b"]);
}

#[test]
fn top_level_object_without_group_or_tags_is_ignored() {
    let mut m = manifest_with(desktop_persona());
    m["other"] = json!({ "note": "x" });
    m["app"] = json!({ "group": "Shop" });
    let got = parse_manifest(&bytes(&m), "155").unwrap();
    assert_eq!(got.init.groups, vec!["Shop"]);
    let mut m = manifest_with(desktop_persona());
    m["other"] = json!({ "note": "x" });
    assert!(parse_manifest(&bytes(&m), "155").unwrap().init.groups.is_empty());
}

#[test]
fn too_many_groups_are_dropped_with_a_warning() {
    let mut m = manifest_with(desktop_persona());
    let tags: Vec<String> = (0..25).map(|i| format!("t{i}")).collect();
    m["app"] = json!({ "tags": tags });
    let got = parse_manifest(&bytes(&m), "155").unwrap();
    assert_eq!(got.init.groups.len(), 20);
    assert!(!got.warnings.is_empty());
}

#[test]
fn name_is_defaulted_and_truncated() {
    let mut m = manifest_with(desktop_persona());
    m["profile"]["name"] = json!("   ");
    assert_eq!(parse_manifest(&bytes(&m), "155").unwrap().init.name, "Imported profile");
    m["profile"]["name"] = json!("n".repeat(100));
    assert_eq!(parse_manifest(&bytes(&m), "155").unwrap().init.name.chars().count(), 64);
}

#[test]
fn unknown_settings_become_warnings() {
    let mut m = manifest_with(desktop_persona());
    m["profile"]["api_log"] = json!("all");
    let got = parse_manifest(&bytes(&m), "155").unwrap();
    assert!(!got.warnings.is_empty());
    let plain = parse_manifest(&bytes(&manifest_with(desktop_persona())), "155").unwrap();
    assert!(plain.warnings.is_empty());
}

/// Burrowser always keeps passkeys in the profile, so only a file that turned that off differs.
#[test]
fn only_a_profile_that_did_not_keep_passkeys_gets_a_passkey_warning() {
    let mut m = manifest_with(desktop_persona());
    m["profile"]["webauthn_capture"] = json!(true);
    assert!(parse_manifest(&bytes(&m), "155").unwrap().warnings.is_empty());
    m["profile"]["webauthn_capture"] = json!(false);
    let w = parse_manifest(&bytes(&m), "155").unwrap().warnings;
    assert!(w.len() == 1 && w[0].contains("passkeys"), "{w:?}");
}
