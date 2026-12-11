//! Where a profile comes out on the internet: a geo endpoint asked through the profile's proxy,
//! or over this computer's own connection without one. "Test proxy" shows it; every launch takes
//! the time zone, languages and WebRTC address from it (ported from the SDK's geoip.ts
//! `probeProxyExit` and `lookupDirectGeo`).
//!
//! At launch ([`exit_for_launch`]): with a proxy and no answer the browser is not opened (it
//! would show a time zone that contradicts its address), except that when the proxy itself
//! works and only the location service failed, an answer for the same route up to
//! [`MAX_STALE`] old is used; without a proxy and no answer this computer's own settings are
//! used. Answers are kept per profile for [`CACHE_TTL`] under a route key (the proxy without its
//! password, or this computer's outgoing address and system proxy), so a changed proxy or
//! network is asked at once and the same route at most every 6 hours.
//!
//! Without a profile proxy the kernel follows the system proxy (no `--proxy-server`), so the
//! direct lookup does too: the `HTTP(S)_PROXY`/`ALL_PROXY`/`NO_PROXY` variables, plus the HTTP
//! and HTTPS proxies of macOS network settings and the Windows Internet Options proxy (reqwest
//! `system-proxy`). Not followed: PAC scripts (automatic proxy configuration) and the macOS
//! SOCKS proxy and bypass list; on Linux only the variables (no desktop proxy settings). With
//! those, the lookup can report another exit than the browser's pages use.
//!
//! Only Burrowser's own endpoint is used, over HTTPS: what it answers will shape the browser's
//! fingerprint, so an answer anyone on the path could rewrite (plain HTTP) is not acceptable,
//! and there is no public fallback. Plain HTTP is allowed only for this computer (tests and
//! local development). Development can point elsewhere with `BURROWSER_GEO_ENDPOINTS`.
//!
//! The endpoint's answer (HTTP 200, JSON), as seen from the address the request came from:
//!
//! ```json
//! {
//!   "ip": "203.0.113.7",          // required: the address the request came from
//!   "country": "PT",              // ISO 3166-1 alpha-2, or null
//!   "countryName": "Portugal",    // or null
//!   "city": "Lisbon",             // or null
//!   "timezone": "Europe/Lisbon",  // required: IANA name
//!   "languages": ["pt-PT", "pt"]  // BCP 47, most common first; [] or null when unknown
//! }
//! ```
//!
//! A missing `ip` or `timezone` (for example nulls when the edge has no geo for the address)
//! counts as no answer, and the next endpoint, if any, is asked.
use std::net::IpAddr;
use std::path::Path;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::types::{ExitGeo, ProxyConfig, ProxyFailure, ProxyScheme, ProxyTestResult};

/// Burrowser's own geo endpoint (the website API).
pub const BURROWSER_GEO_URL: &str = "https://burrowser.com/api/v1/geo";
/// Comma-separated endpoints that replace the default (development).
pub const GEO_ENDPOINTS_ENV: &str = "BURROWSER_GEO_ENDPOINTS";
/// Per endpoint.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(8);

/// How long an exit stays good for the same route.
pub const CACHE_TTL: Duration = Duration::from_secs(6 * 3600);
/// The oldest answer a proxied launch may still use when the proxy works but the location
/// service does not answer.
pub const MAX_STALE: Duration = Duration::from_secs(7 * 24 * 3600);

/// The endpoints from `BURROWSER_GEO_ENDPOINTS`, else Burrowser's own. Entries that are not
/// used are logged (scheme and host only: a URL may carry a token).
pub fn default_geo_endpoints() -> Vec<String> {
    let value = std::env::var(GEO_ENDPOINTS_ENV).ok();
    for bad in rejected_geo_endpoints(value.as_deref()) {
        log::warn!("{GEO_ENDPOINTS_ENV}: ignored {bad}: only https, or http to this computer, is used");
    }
    geo_endpoints_from(value.as_deref())
}

/// The usable endpoints of a comma-separated override (see [`usable_endpoint`]); Burrowser's own
/// when the override is unset or has none.
pub fn geo_endpoints_from(value: Option<&str>) -> Vec<String> {
    let list: Vec<String> = entries(value).filter(|u| usable_endpoint(u)).map(str::to_string).collect();
    if list.is_empty() {
        vec![BURROWSER_GEO_URL.to_string()]
    } else {
        list
    }
}

/// The entries of an override that [`geo_endpoints_from`] leaves out, each as scheme and host
/// only (never a path, query or user info), for the log.
pub fn rejected_geo_endpoints(value: Option<&str>) -> Vec<String> {
    entries(value)
        .filter(|u| !usable_endpoint(u))
        .map(|u| match url::Url::parse(u) {
            Ok(p) => format!("{}://{}", p.scheme(), p.host_str().unwrap_or("")),
            Err(_) => "an entry that is not a URL".to_string(),
        })
        .collect()
}

fn entries(value: Option<&str>) -> impl Iterator<Item = &str> {
    value.unwrap_or("").split(',').map(str::trim).filter(|u| !u.is_empty())
}

/// HTTPS, or plain HTTP to this computer only (127.0.0.1, ::1, localhost).
pub fn usable_endpoint(url: &str) -> bool {
    let Ok(u) = url::Url::parse(url) else { return false };
    match u.scheme() {
        "https" => u.host().is_some(),
        "http" => match u.host() {
            Some(url::Host::Ipv4(a)) => a.is_loopback(),
            Some(url::Host::Ipv6(a)) => a.is_loopback(),
            Some(url::Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
            None => false,
        },
        _ => false,
    }
}

#[derive(serde::Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct GeoBody {
    ip: Option<String>,
    country: Option<String>,
    country_name: Option<String>,
    city: Option<String>,
    timezone: Option<String>,
    languages: Option<Vec<String>>,
}

/// Parses the endpoint's answer (shape in the module docs).
pub fn parse_geo_body(body: &str) -> Result<ExitGeo, String> {
    if body.trim().is_empty() {
        return Err("the location service sent an empty answer".into());
    }
    let b: GeoBody = serde_json::from_str(body).map_err(|_| format!("the location service sent something else: {}", preview(body)))?;
    let s = |v: Option<String>| v.unwrap_or_default();
    let (ip, timezone) = (s(b.ip), s(b.timezone));
    if ip.is_empty() {
        return Err("the location service sent no address".into());
    }
    if timezone.is_empty() {
        return Err("the location service has no location for this address".into());
    }
    Ok(ExitGeo {
        ip,
        country: s(b.country_name),
        country_code: s(b.country),
        city: s(b.city),
        timezone,
        languages: b.languages.unwrap_or_default(),
    })
}

fn preview(s: &str) -> String {
    let line = s.trim().lines().next().unwrap_or("");
    line.chars().take(80).collect()
}

/// Why no location came back. `detail` (for `LookupFailed`) is plain text without the password.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LookupFailure {
    pub reason: ProxyFailure,
    pub detail: Option<String>,
}

type Failure = LookupFailure;

/// Asks each usable endpoint (see [`usable_endpoint`]; others are skipped, never asked) through
/// `proxy` (already checked with `normalize_proxy`), or directly when there is none, until one
/// gives a location. Returns it with the round trip in ms. `timeout` is per endpoint. A refused
/// login stops at once (every endpoint would get the same answer); otherwise the most telling
/// failure is reported: authentication, then connection, then timeout, then a failed lookup.
pub async fn lookup(proxy: Option<&ProxyConfig>, endpoints: &[String], timeout: Duration) -> Result<(ExitGeo, u64), LookupFailure> {
    let mut failures = Vec::new();
    match client(proxy, timeout) {
        Ok(c) => {
            for url in endpoints.iter().filter(|u| usable_endpoint(u)) {
                match ask(&c, url, proxy.is_some()).await {
                    Ok(found) => return Ok(found),
                    Err(f) => {
                        let stop = f.reason == ProxyFailure::AuthFailed;
                        failures.push(f);
                        if stop {
                            break;
                        }
                    }
                }
            }
        }
        Err(detail) => failures.push(Failure { reason: ProxyFailure::CannotConnect, detail: Some(detail) }),
    }
    let rank = |r: ProxyFailure| match r {
        ProxyFailure::AuthFailed => 0,
        ProxyFailure::CannotConnect => 1,
        ProxyFailure::Timeout => 2,
        ProxyFailure::LookupFailed => 3,
    };
    let f = failures.into_iter().min_by_key(|f| rank(f.reason)).unwrap_or(Failure {
        reason: ProxyFailure::LookupFailed,
        detail: Some("no location service is set up".into()),
    });
    let password = proxy.and_then(|p| p.password.as_deref());
    Err(Failure { reason: f.reason, detail: f.detail.map(|d| redact(&d, password)) })
}

/// "Test proxy": [`lookup`] through `proxy`, with the failure said for the person.
pub async fn test_proxy(proxy: &ProxyConfig, endpoints: &[String], timeout: Duration) -> ProxyTestResult {
    match lookup(Some(proxy), endpoints, timeout).await {
        Ok((exit, latency_ms)) => ProxyTestResult::Ok { exit, latency_ms },
        Err(f) => ProxyTestResult::Failed { reason: f.reason, message: redact(&message(proxy, &f), proxy.password.as_deref()) },
    }
}

/// One profile's last known exit: where it came out (`route`, see [`route_key`]), and when
/// (ms since the epoch). Kept in the profile's folder; never holds the proxy password.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CachedExit {
    pub route: String,
    pub exit: ExitGeo,
    pub checked_at: i64,
}

/// What an exit depends on: the proxy as set (scheme, host, port and user name; a new password
/// for the same account does not move the exit), or, without one, this computer's outgoing
/// address (`local`), which changes with the network (another Wi-Fi, a VPN switched on).
pub fn route_key(proxy: Option<&ProxyConfig>, local: Option<IpAddr>) -> String {
    match proxy {
        Some(p) => match p.username.as_deref() {
            Some(u) => format!("proxy {}://{u}@{}", p.scheme.as_str(), &p.server()[p.scheme.as_str().len() + 3..]),
            None => format!("proxy {}", p.server()),
        },
        None => format!("direct {}", local.map_or_else(|| "unknown".to_string(), |a| a.to_string())),
    }
}

/// The route a launch takes now: [`route_key`], and without a profile proxy also the system
/// proxy this computer would use for the location service (switching one on or off moves the
/// exit).
pub fn current_route(proxy: Option<&ProxyConfig>) -> String {
    match proxy {
        Some(_) => route_key(proxy, None),
        None => format!("{} via {}", route_key(None, local_route_addr()), system_proxy().as_deref().unwrap_or("none")),
    }
}

/// The system proxy for an HTTPS request to the location service, as reqwest's `system-proxy`
/// finds it (without user info), or None.
pub fn system_proxy() -> Option<String> {
    let dst: http::Uri = BURROWSER_GEO_URL.parse().ok()?;
    let found = hyper_util::client::proxy::matcher::Matcher::from_system().intercept(&dst)?;
    let u = found.uri();
    Some(format!("{}://{}", u.scheme_str().unwrap_or("http"), u.authority().map(|a| a.as_str().rsplit('@').next().unwrap_or("")).unwrap_or("")))
}

/// The address this computer would send internet traffic from. Connecting a UDP socket only
/// picks a route; nothing is sent.
pub fn local_route_addr() -> Option<IpAddr> {
    let s = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    // TEST-NET-1: never reached, only routed.
    s.connect("192.0.2.1:9").ok()?;
    s.local_addr().ok().map(|a| a.ip())
}

/// The cached exit at `path`, if any and readable.
pub fn read_cache(path: &Path) -> Option<CachedExit> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

fn write_cache(path: &Path, c: &CachedExit) -> std::io::Result<()> {
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(c)?)?;
    std::fs::rename(&tmp, path)
}

/// The exit a launch presents.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LaunchExit {
    pub exit: ExitGeo,
    /// Through the profile's proxy (not this computer's own connection).
    pub via_proxy: bool,
    /// Set when the location service failed and an older answer was used: when that answer was
    /// looked up (ms since the epoch).
    pub stale_since: Option<i64>,
}

/// The exit a launch should present, cached at `path` (see the module docs). With a proxy a
/// failure is returned (the launch is refused) unless the proxy works and a cached answer for
/// the same route is at most [`MAX_STALE`] old; without one it is `Ok(None)`: this computer's
/// own settings are used. `now_ms` is the current time (ms since the epoch).
pub async fn exit_for_launch(
    path: &Path,
    proxy: Option<&ProxyConfig>,
    endpoints: &[String],
    timeout: Duration,
    now_ms: i64,
) -> Result<Option<LaunchExit>, LookupFailure> {
    let route = current_route(proxy);
    let via_proxy = proxy.is_some();
    let cached = read_cache(path).filter(|c| c.route == route);
    let age = |c: &CachedExit| now_ms.saturating_sub(c.checked_at);
    if let Some(c) = cached.as_ref().filter(|c| (0..CACHE_TTL.as_millis() as i64).contains(&age(c))) {
        return Ok(Some(LaunchExit { exit: c.exit.clone(), via_proxy, stale_since: None }));
    }
    match lookup(proxy, endpoints, timeout).await {
        Ok((exit, _)) => {
            // A cache that cannot be written only means asking again next time.
            let _ = write_cache(path, &CachedExit { route, exit: exit.clone(), checked_at: now_ms });
            Ok(Some(LaunchExit { exit, via_proxy, stale_since: None }))
        }
        // The proxy works, only the location service failed: a recent enough answer will do.
        Err(f) if via_proxy && f.reason == ProxyFailure::LookupFailed => {
            match cached.filter(|c| (0..=MAX_STALE.as_millis() as i64).contains(&age(c))) {
                Some(c) => Ok(Some(LaunchExit { exit: c.exit, via_proxy, stale_since: Some(c.checked_at) })),
                None => Err(f),
            }
        }
        Err(f) if via_proxy => Err(f),
        Err(_) => Ok(None),
    }
}

/// The cached exit for the route `proxy` would take now, however old (what the profile page
/// shows; nothing is asked).
pub fn cached_exit(path: &Path, proxy: Option<&ProxyConfig>) -> Option<ExitGeo> {
    let route = current_route(proxy);
    read_cache(path).filter(|c| c.route == route).map(|c| c.exit)
}

fn message(proxy: &ProxyConfig, f: &Failure) -> String {
    match f.reason {
        ProxyFailure::CannotConnect => format!(
            "Burrowser couldn't connect through the proxy at {}:{}. Check the host and port, and that the proxy is running.",
            proxy.host, proxy.port
        ),
        ProxyFailure::AuthFailed if proxy.username.is_none() => {
            "The proxy asks for a user name and password. Enter them, then test again.".into()
        }
        ProxyFailure::AuthFailed => "The proxy didn't accept the user name or password. Check them, then test again.".into(),
        ProxyFailure::Timeout => "The proxy didn't answer in time. Check that it is running, then test again.".into(),
        ProxyFailure::LookupFailed => format!(
            "Burrowser couldn't look up the proxy's location ({}). Try again in a moment.",
            f.detail.as_deref().unwrap_or("no answer")
        ),
    }
}

/// Removes the password (as typed and percent-encoded) from text that may have come from an
/// HTTP library or a proxy.
fn redact(text: &str, password: Option<&str>) -> String {
    let Some(pw) = password.filter(|p| !p.is_empty()) else { return text.to_string() };
    let encoded: String = url::form_urlencoded::byte_serialize(pw.as_bytes()).collect();
    text.replace(pw, "***").replace(&encoded, "***")
}

fn client(proxy: Option<&ProxyConfig>, timeout: Duration) -> Result<reqwest::Client, String> {
    let builder = reqwest::Client::builder().connect_timeout(timeout).timeout(timeout).redirect(reqwest::redirect::Policy::none());
    let Some(proxy) = proxy else {
        // This computer's own connection, through the system proxy like the kernel (reqwest's
        // default; see the module docs for what is not followed).
        return builder.build().map_err(|_| "the connection could not be set up".to_string());
    };
    // socks5h: the proxy resolves names, as the kernel's SOCKS5 does.
    let scheme = match proxy.scheme {
        ProxyScheme::Http => "http",
        ProxyScheme::Https => "https",
        ProxyScheme::Socks5 => "socks5h",
    };
    let host = if proxy.host.contains(':') { format!("[{}]", proxy.host) } else { proxy.host.clone() };
    let mut p = reqwest::Proxy::all(format!("{scheme}://{host}:{}", proxy.port)).map_err(|_| "the proxy address is not valid".to_string())?;
    if let Some(user) = proxy.username.as_deref() {
        p = p.basic_auth(user, proxy.password.as_deref().unwrap_or(""));
    }
    builder.proxy(p).build().map_err(|_| "the proxy could not be set up".to_string())
}

async fn ask(c: &reqwest::Client, url: &str, proxied: bool) -> Result<(ExitGeo, u64), Failure> {
    let started = Instant::now();
    let res = c.get(url).header("accept", "application/json").send().await.map_err(|e| classify(e, proxied))?;
    let status = res.status();
    if status.as_u16() == 407 {
        return Err(Failure { reason: ProxyFailure::AuthFailed, detail: None });
    }
    if !status.is_success() {
        return Err(Failure { reason: ProxyFailure::LookupFailed, detail: Some(format!("the location service answered HTTP {}", status.as_u16())) });
    }
    let body = res.text().await.map_err(|e| classify(e, proxied))?;
    let latency_ms = started.elapsed().as_millis() as u64;
    let exit = parse_geo_body(&body).map_err(|d| Failure { reason: ProxyFailure::LookupFailed, detail: Some(d) })?;
    Ok((exit, latency_ms))
}

/// Sorts a request error by what the person can do about it. The proxy layers report auth
/// failures only as text ("proxy authorization required" for a refused CONNECT, "credentials not
/// accepted" and friends from the SOCKS5 handshake), so the error chain is searched for those.
///
/// A connection error is the proxy's fault only when the proxy itself could not be reached or
/// misbehaved. A proxy that answered but could not reach the endpoint (a non-200 answer to
/// CONNECT such as 502, or a SOCKS5 reply like "connection refused" or "host unreachable")
/// works: that is a failed lookup. hyper-util says so as "tunnel error: unsuccessful" and
/// "SOCKS error: <reply>"; failing to reach the proxy is "failed to create underlying
/// connection" in both.
fn classify(e: reqwest::Error, proxied: bool) -> Failure {
    let mut chain = String::new();
    let mut src: Option<&dyn std::error::Error> = Some(&e);
    while let Some(s) = src {
        chain.push_str(&s.to_string().to_ascii_lowercase());
        chain.push('\n');
        src = s.source();
    }
    const AUTH: [&str; 4] = [
        "proxy authorization required",
        "credentials not accepted",
        "does not support user/pass authentication",
        "implements authentication incorrectly",
    ];
    const BEYOND_PROXY: [&str; 7] = [
        "tunnel error: unsuccessful",
        "socks error: general server failure",
        "socks error: connection not allowed",
        "socks error: network unreachable",
        "socks error: host unreachable",
        "socks error: connection refused",
        "socks error: ttl expired",
    ];
    if proxied && BEYOND_PROXY.iter().any(|b| chain.contains(b)) {
        return Failure { reason: ProxyFailure::LookupFailed, detail: Some("the proxy couldn't reach the location service".into()) };
    }
    let reason = if AUTH.iter().any(|a| chain.contains(a)) {
        ProxyFailure::AuthFailed
    } else if e.is_timeout() || chain.contains("timed out") {
        ProxyFailure::Timeout
    } else if e.is_connect() {
        ProxyFailure::CannotConnect
    } else {
        // Detail without the URL; the caller removes the password anyway.
        return Failure { reason: ProxyFailure::LookupFailed, detail: Some(e.without_url().to_string()) };
    };
    Failure { reason, detail: None }
}
