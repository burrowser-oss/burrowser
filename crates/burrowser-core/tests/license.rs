// License providers kept in the core: env (FP_LICENSE) and static. The HTTP client lives in
// the shell.
use burrowser_core::license::{EnvLicense, LicenseProvider, StaticLicense};
use burrowser_core::CoreError;

#[tokio::test]
async fn env_license_reads_fp_license() {
    let e = EnvLicense::from_value(None).token().await.unwrap_err();
    assert!(matches!(e, CoreError::NoLicense(_)));
    assert_eq!(EnvLicense::from_value(Some("abc.def".into())).token().await.unwrap(), "abc.def");
}

#[tokio::test]
async fn static_license_returns_its_token() {
    assert_eq!(StaticLicense("t.k".into()).token().await.unwrap(), "t.k");
}
