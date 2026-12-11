// Library rows are checked before a persona is made from them: anything outside what a real
// capture of that kind of device looks like is refused (and the next source is used).
use burrowser_core::engine::devices::{builtin_devices, parse_pick_answer, DeviceError, DeviceOs, MAX_LIBRARY_ANSWER_BYTES};
use serde_json::{json, Value};

fn fixtures() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/persona")
}

fn windows_row() -> Value {
    serde_json::from_str(&std::fs::read_to_string(fixtures().join("windows-row-webgpu.json")).unwrap()).unwrap()
}

fn android_row() -> Value {
    serde_json::to_value(&builtin_devices()[0]).unwrap()
}

fn answer(row: &Value, os: DeviceOs) -> Result<(), DeviceError> {
    parse_pick_answer(&json!({ "device": row }).to_string(), os).map(|_| ())
}

/// The row with `f` applied must be refused as unusable.
fn refused(os: DeviceOs, f: impl FnOnce(&mut Value)) -> String {
    let mut row = if os == DeviceOs::Windows { windows_row() } else { android_row() };
    f(&mut row);
    match answer(&row, os) {
        Err(DeviceError::Rejected(why)) => why,
        other => panic!("expected a refused row, got {other:?}"),
    }
}

#[test]
fn real_rows_pass() {
    answer(&windows_row(), DeviceOs::Windows).unwrap();
    let plain: Value = serde_json::from_str(&std::fs::read_to_string(fixtures().join("windows-row.json")).unwrap()).unwrap();
    answer(&plain, DeviceOs::Windows).unwrap();
    for row in builtin_devices() {
        answer(&serde_json::to_value(row).unwrap(), DeviceOs::Android).unwrap();
    }
    // A fixed Chrome major instead of the template is fine: it is replaced at launch.
    let mut fixed = windows_row();
    fixed["ua"] = json!("Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/141.0.0.0 Safari/537.36");
    answer(&fixed, DeviceOs::Windows).unwrap();
}

#[test]
fn webgpu_keys_and_types_are_whitelisted() {
    refused(DeviceOs::Windows, |r| r["webgpu"]["script"] = json!("x"));
    refused(DeviceOs::Windows, |r| r["webgpu"]["vendor"] = json!(7));
    refused(DeviceOs::Windows, |r| r["webgpu"]["architecture"] = json!(["a"]));
    refused(DeviceOs::Windows, |r| r["webgpu"]["features"] = json!(["shader-f16", 3]));
    refused(DeviceOs::Windows, |r| r["webgpu"]["features"] = json!("shader-f16"));
    refused(DeviceOs::Windows, |r| r["webgpu"]["limits"]["maxBindGroups"] = json!("4"));
    refused(DeviceOs::Windows, |r| r["webgpu"]["limits"] = json!([4]));
    refused(DeviceOs::Windows, |r| r["webgpu"]["limits"]["maxBindGroups"] = json!(-1));
    refused(DeviceOs::Windows, |r| r["webgpu"]["subgroupMinSize"] = json!("32"));
    refused(DeviceOs::Windows, |r| r["webgpu"]["subgroupMaxSize"] = json!(1_000_000));
}

#[test]
fn webgl_params_are_numbers() {
    refused(DeviceOs::Windows, |r| r["webgl"]["params"] = json!({ "3379": "16384" }));
    refused(DeviceOs::Windows, |r| r["webgl"]["params"] = json!({ "3379": { "x": 1 } }));
    refused(DeviceOs::Windows, |r| r["webgl"]["params"] = json!({ "3379": [1, "2"] }));
    refused(DeviceOs::Windows, |r| r["webgl"]["params"] = json!([16384]));
    refused(DeviceOs::Windows, |r| r["webgl"]["params"] = json!({ "VERSION": 1 }));
    refused(DeviceOs::Windows, |r| r["webgl"]["shaderPrecision"] = json!({ "vertex-high": ["127"] }));
    // Arrays of numbers are fine (for example MAX_VIEWPORT_DIMS).
    let mut ok = windows_row();
    ok["webgl"]["params"] = json!({ "3379": 16384, "3386": [32767, 32767] });
    answer(&ok, DeviceOs::Windows).unwrap();
}

#[test]
fn the_ua_follows_the_kernel() {
    let why = refused(DeviceOs::Windows, |r| r["ua"] = json!("Mozilla/5.0 (Windows NT 10.0; Win64; x64) Firefox/140.0"));
    assert!(why.contains("Chrome"), "{why}");
    refused(DeviceOs::Windows, |r| r["ua"] = json!("Mozilla/5.0 (Windows NT 10.0; Win64; x64) Chrome/abc"));
    // The UA names the system the row claims.
    refused(DeviceOs::Windows, |r| r["ua"] = json!("Mozilla/5.0 (Linux; Android 10; K) Chrome/{major}.0 Mobile Safari/537.36"));
    refused(DeviceOs::Android, |r| r["ua"] = json!("Mozilla/5.0 (Windows NT 10.0; Win64; x64) Chrome/{major}.0.0.0 Safari/537.36"));
}

#[test]
fn the_platform_matches_the_system() {
    refused(DeviceOs::Windows, |r| r["navigator"]["platform"] = json!("Linux armv81"));
    refused(DeviceOs::Windows, |r| r["navigator"]["platform"] = json!("MacIntel"));
    refused(DeviceOs::Windows, |r| r["navigator"]["uaData"]["platform"] = json!("Android"));
    refused(DeviceOs::Android, |r| r["navigator"]["platform"] = json!("Win32"));
    refused(DeviceOs::Android, |r| r["navigator"]["platform"] = json!("Linux x86_64"));
    refused(DeviceOs::Android, |r| r["navigator"]["uaData"]["platform"] = json!("Windows"));
    let mut ok = android_row();
    ok["navigator"]["platform"] = json!("Linux aarch64");
    answer(&ok, DeviceOs::Android).unwrap();
    // Without one, the kernel is given the system's own (Win32, Windows), as in the SDK.
    let mut bare = windows_row();
    bare["navigator"].as_object_mut().unwrap().remove("platform");
    answer(&bare, DeviceOs::Windows).unwrap();
}

#[test]
fn numbers_are_in_range() {
    refused(DeviceOs::Windows, |r| r["screen"]["width"] = json!(100_000));
    refused(DeviceOs::Windows, |r| r["screen"]["height"] = json!(50));
    refused(DeviceOs::Windows, |r| r["screen"]["availWidth"] = json!(4000));
    refused(DeviceOs::Windows, |r| r["screen"]["devicePixelRatio"] = json!(20));
    refused(DeviceOs::Windows, |r| r["screen"]["colorDepth"] = json!(1000));
    refused(DeviceOs::Windows, |r| r["navigator"]["hardwareConcurrency"] = json!(1000));
    refused(DeviceOs::Windows, |r| r["navigator"]["hardwareConcurrency"] = json!(2.5));
    refused(DeviceOs::Windows, |r| r["navigator"]["deviceMemory"] = json!(3));
    refused(DeviceOs::Windows, |r| r["navigator"]["deviceMemory"] = json!(512));
    refused(DeviceOs::Windows, |r| r["navigator"]["maxTouchPoints"] = json!(500));
    refused(DeviceOs::Windows, |r| r["navigator"]["maxTouchPoints"] = json!(-1));
}

#[test]
fn a_huge_answer_is_refused() {
    assert_eq!(MAX_LIBRARY_ANSWER_BYTES, 1024 * 1024);
}
