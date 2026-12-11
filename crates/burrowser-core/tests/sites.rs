// Signed-in sites: cookies grouped by registrable domain, values never read.
use burrowser_core::sites::{group_sites, registrable_domain};
use burrowser_core::SiteInfo;
use serde_json::json;

#[test]
fn registrable_domains_use_the_embedded_suffix_list() {
    assert_eq!(registrable_domain("accounts.google.com").as_deref(), Some("google.com"));
    assert_eq!(registrable_domain(".github.com").as_deref(), Some("github.com"));
    assert_eq!(registrable_domain("www.bbc.co.uk").as_deref(), Some("bbc.co.uk"));
    assert_eq!(registrable_domain("shop.example.com.au").as_deref(), Some("example.com.au"));
    assert_eq!(registrable_domain("m.taobao.com.cn").as_deref(), Some("taobao.com.cn"));
    assert_eq!(registrable_domain("user.github.io").as_deref(), Some("user.github.io"));
    assert_eq!(registrable_domain("example.com").as_deref(), Some("example.com"));
    assert_eq!(registrable_domain("localhost").as_deref(), Some("localhost"));
    assert_eq!(registrable_domain("127.0.0.1").as_deref(), Some("127.0.0.1"));
    assert_eq!(registrable_domain("[::1]").as_deref(), Some("[::1]"));
    assert_eq!(registrable_domain("co.uk"), None, "a bare public suffix is no site");
    assert_eq!(registrable_domain(""), None);
}

#[test]
fn cookies_group_by_site_without_values() {
    let cookies = json!([
        { "name": "SID", "value": "secret-1", "domain": ".google.com", "session": false },
        { "name": "NID", "value": "secret-2", "domain": "accounts.google.com", "session": true },
        { "name": "a", "value": "secret-3", "domain": "www.bbc.co.uk", "session": true },
        { "name": "b", "value": "secret-4", "domain": "localhost" },
        { "name": "c", "value": "secret-5", "domain": "co.uk" }
    ]);
    let sites = group_sites(cookies.as_array().unwrap());
    assert_eq!(
        sites,
        vec![
            SiteInfo { site: "google.com".into(), cookie_count: 2, last_seen: None },
            SiteInfo { site: "bbc.co.uk".into(), cookie_count: 1, last_seen: None },
            SiteInfo { site: "localhost".into(), cookie_count: 1, last_seen: None },
        ]
    );
    let text = serde_json::to_string(&sites).unwrap();
    assert!(!text.contains("secret"));
}
