//! Signed-in sites: cookies grouped by registrable domain ("eTLD+1"). The public suffix
//! handling is a compact embedded list of common multi-label suffixes (no download); any other
//! domain is taken as one-label suffix. Cookie values are never read.
use std::collections::HashMap;

use serde_json::Value;

use crate::types::SiteInfo;

/// Multi-label public suffixes that are common enough to matter here.
const MULTI_LABEL_SUFFIXES: &[&str] = &[
    // United Kingdom
    "co.uk", "org.uk", "me.uk", "ltd.uk", "plc.uk", "net.uk", "ac.uk", "gov.uk", "nhs.uk", "sch.uk",
    // Australia, New Zealand
    "com.au", "net.au", "org.au", "edu.au", "gov.au", "id.au", "co.nz", "org.nz", "net.nz", "govt.nz",
    // China, Hong Kong, Taiwan
    "com.cn", "net.cn", "org.cn", "gov.cn", "edu.cn", "ac.cn", "com.hk", "org.hk", "net.hk", "edu.hk", "gov.hk",
    "com.tw", "org.tw", "net.tw", "edu.tw", "gov.tw", "idv.tw",
    // Japan, Korea, Singapore, India
    "co.jp", "ne.jp", "or.jp", "ac.jp", "go.jp", "ad.jp", "co.kr", "or.kr", "ne.kr", "ac.kr", "go.kr",
    "com.sg", "org.sg", "net.sg", "edu.sg", "gov.sg", "co.in", "net.in", "org.in", "ac.in", "gov.in", "firm.in",
    // Americas
    "com.br", "net.br", "org.br", "gov.br", "com.mx", "org.mx", "gob.mx", "com.ar", "org.ar", "gob.ar",
    "com.co", "com.pe", "com.ve", "com.uy",
    // Europe, Middle East, Africa
    "com.tr", "org.tr", "gov.tr", "com.pl", "co.il", "org.il", "ac.il", "co.za", "org.za", "gov.za",
    "com.ua", "com.ru", "com.eg", "com.sa", "com.my", "com.ph", "com.vn", "co.id", "co.th", "in.th",
    // Shared hosting where each subdomain is its own site
    "github.io", "gitlab.io", "pages.dev", "workers.dev", "vercel.app", "netlify.app", "herokuapp.com",
    "appspot.com", "web.app", "firebaseapp.com", "blogspot.com", "s3.amazonaws.com", "cloudfront.net",
    "azurewebsites.net", "fly.dev", "onrender.com",
];

/// The registrable domain of a cookie domain or host. IP addresses and single-label hosts are
/// their own site; a bare public suffix is None.
pub fn registrable_domain(host: &str) -> Option<String> {
    let h = host.trim().trim_start_matches('.').trim_end_matches('.').to_ascii_lowercase();
    if h.is_empty() {
        return None;
    }
    if h.starts_with('[') || h.parse::<std::net::IpAddr>().is_ok() || !h.contains('.') {
        return Some(h);
    }
    let labels: Vec<&str> = h.split('.').collect();
    let suffix_len = MULTI_LABEL_SUFFIXES
        .iter()
        .filter(|s| h == **s || h.ends_with(&format!(".{s}")))
        .map(|s| s.split('.').count())
        .max()
        .unwrap_or(1);
    if labels.len() <= suffix_len {
        return None;
    }
    Some(labels[labels.len() - suffix_len - 1..].join("."))
}

/// Groups CDP cookies (`Storage.getCookies`) by site, in order of first appearance. Session
/// cookies count too. Only `domain` is read.
pub fn group_sites(cookies: &[Value]) -> Vec<SiteInfo> {
    let mut order: Vec<String> = Vec::new();
    let mut counts: HashMap<String, u32> = HashMap::new();
    for c in cookies {
        let Some(site) = c.get("domain").and_then(Value::as_str).and_then(registrable_domain) else { continue };
        let n = counts.entry(site.clone()).or_insert(0);
        if *n == 0 {
            order.push(site);
        }
        *n += 1;
    }
    order.into_iter().map(|site| SiteInfo { cookie_count: counts[&site], site, last_seen: None }).collect()
}
