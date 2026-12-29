//! Identity rows as the UI shows them: status pill, agent, ordering.

use crate::core_api::{HandoffNotice, IdentityInfo, OpenedBy, SessionInfo};
use serde::Serialize;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum IdentityStatus {
    /// A person must act (handoff active or queued for it).
    Needs,
    /// A browser is open for it.
    Working,
    /// No window, nothing running.
    Idle,
    /// Its browser exited unexpectedly.
    Stopped,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IdentityView {
    pub id: String,
    pub name: String,
    pub created_at: i64,
    pub last_used_at: Option<i64>,
    pub groups: Vec<String>,
    /// Avatar tone 0..=2, stable per identity.
    pub tone: u8,
    pub status: IdentityStatus,
    pub session_id: Option<String>,
    pub agent: Option<String>,
    /// Its browser is running (the sidebar shows a live dot).
    pub running: bool,
    /// Cloud sync, "off" when the profile does not sync. Filled in by `Shell::identities`.
    pub sync: crate::core_api::SyncState,
}

pub struct Inputs<'a> {
    pub identities: &'a [IdentityInfo],
    pub sessions: &'a [SessionInfo],
    pub handoff: Option<&'a HandoffNotice>,
    /// identity name -> agent driving it right now
    pub agents: &'a HashMap<String, String>,
    /// identity ids whose browser crashed since last use
    pub crashed: &'a HashSet<String>,
}

pub fn tone_of(id: &str) -> u8 {
    // FNV-1a: stable across runs and platforms
    let mut h: u32 = 0x811c9dc5;
    for b in id.bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x01000193);
    }
    (h % 3) as u8
}

/// Builds rows sorted Needs you first, then Working, then most recently used.
pub fn identity_views(i: Inputs<'_>) -> Vec<IdentityView> {
    let key = |s: &str| s.to_lowercase();
    let needs_session = i.handoff.map(|h| h.session_id.as_str());
    let mut rows: Vec<IdentityView> = i
        .identities
        .iter()
        .map(|id| {
            let session = i.sessions.iter().find(|s| s.identity == id.id || key(&s.identity_name) == key(&id.name));
            let status = match session {
                Some(s) if s.needs_you || Some(s.id.as_str()) == needs_session => IdentityStatus::Needs,
                Some(_) => IdentityStatus::Working,
                None if i.crashed.contains(&id.id) => IdentityStatus::Stopped,
                None => IdentityStatus::Idle,
            };
            IdentityView {
                id: id.id.clone(),
                name: id.name.clone(),
                created_at: id.created_at,
                last_used_at: id.last_used_at,
                groups: id.groups.clone(),
                tone: tone_of(&id.id),
                status,
                session_id: session.map(|s| s.id.clone()),
                agent: i.agents.iter().find(|(k, _)| key(k) == key(&id.name)).map(|(_, v)| v.clone()),
                running: session.is_some(),
                sync: crate::core_api::SyncState::Off,
            }
        })
        .collect();
    let rank = |s: IdentityStatus| match s {
        IdentityStatus::Needs => 0,
        IdentityStatus::Working => 1,
        IdentityStatus::Stopped => 2,
        IdentityStatus::Idle => 3,
    };
    rows.sort_by(|a, b| {
        rank(a.status)
            .cmp(&rank(b.status))
            .then(b.last_used_at.unwrap_or(b.created_at).cmp(&a.last_used_at.unwrap_or(a.created_at)))
    });
    rows
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum BrowserStatus {
    /// A person must act in it.
    Needs,
    /// An agent drives it in the background.
    Working,
    /// Its window is on screen.
    Open,
    /// Running with the window hidden, nobody driving it.
    Tucked,
}

/// A running browser as the Browsers screen shows it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BrowserView {
    pub session_id: String,
    pub identity_id: String,
    pub identity_name: String,
    pub tone: u8,
    pub url: Option<String>,
    pub title: Option<String>,
    pub host: Option<String>,
    pub shown: bool,
    pub opened_by: OpenedBy,
    /// The conversation agent driving it right now, if any (e.g. "Claude Code").
    pub agent: Option<String>,
    pub status: BrowserStatus,
    pub started_at: i64,
    /// Conversation runs (run ids) that opened or used it, so a conversation shows its own
    /// browsers.
    pub run_ids: Vec<String>,
}

/// `https://www.example.com/a` -> `example.com`; None for blank and internal pages.
pub fn display_host(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    if !matches!(scheme, "http" | "https") {
        return None;
    }
    let host = rest.split(['/', '?', '#']).next()?.rsplit('@').next()?;
    let host = host.split(':').next()?.trim_start_matches("www.");
    (!host.is_empty()).then(|| host.to_lowercase())
}

/// Running browsers sorted Needs you first, then Working, Open, Tucked away, newest first.
/// `runs` maps run keys to run ids.
pub fn browser_views(
    sessions: &[SessionInfo],
    identities: &[IdentityInfo],
    handoff: Option<&HandoffNotice>,
    agents: &HashMap<String, String>,
    runs: &HashMap<String, String>,
) -> Vec<BrowserView> {
    let key = |s: &str| s.to_lowercase();
    let mut rows: Vec<BrowserView> = sessions
        .iter()
        .map(|s| {
            let ident = identities.iter().find(|i| i.id == s.identity || key(&i.name) == key(&s.identity_name));
            let identity_id = ident.map(|i| i.id.clone()).unwrap_or_else(|| s.identity.clone());
            // a conversation run in this identity, else the MCP agent using the person's browser
            let agent = agents
                .iter()
                .find(|(k, _)| key(k) == key(&s.identity_name))
                .map(|(_, v)| v.clone())
                .or_else(|| s.in_use_by.clone().filter(|n| !n.trim().is_empty()));
            let needs = s.needs_you || handoff.is_some_and(|h| h.session_id == s.id);
            let status = if needs {
                BrowserStatus::Needs
            } else if s.shown {
                BrowserStatus::Open
            } else if agent.is_some() || matches!(s.opened_by, OpenedBy::Agent { .. }) {
                BrowserStatus::Working
            } else {
                BrowserStatus::Tucked
            };
            BrowserView {
                session_id: s.id.clone(),
                tone: tone_of(&identity_id),
                identity_id,
                identity_name: s.identity_name.clone(),
                host: s.url.as_deref().and_then(display_host),
                url: s.url.clone(),
                title: s.title.clone().filter(|t| !t.trim().is_empty()),
                shown: s.shown,
                opened_by: s.opened_by.clone(),
                agent,
                status,
                started_at: s.started_at,
                run_ids: s.runs.iter().filter_map(|k| runs.get(k).cloned()).collect(),
            }
        })
        .collect();
    let rank = |s: BrowserStatus| match s {
        BrowserStatus::Needs => 0,
        BrowserStatus::Working => 1,
        BrowserStatus::Open => 2,
        BrowserStatus::Tucked => 3,
    };
    rows.sort_by(|a, b| rank(a.status).cmp(&rank(b.status)).then(b.started_at.cmp(&a.started_at)));
    rows
}

/// Drops run keys no open browser names and whose run has ended.
pub fn prune_run_keys(keys: &mut HashMap<String, String>, used: &std::collections::HashSet<String>, going: &std::collections::HashSet<String>) {
    keys.retain(|k, run| used.contains(k) || going.contains(run));
}

/// One conversation run that is in progress.
#[derive(Debug, Clone, PartialEq)]
pub struct RunInfo {
    /// Names of the identities the agent opened in this run so far. Only these show the agent;
    /// the rest of the run's scope does not.
    pub identities: Vec<String>,
    pub agent: String,
}

impl RunInfo {
    pub fn new(agent: impl Into<String>) -> Self {
        Self { identities: vec![], agent: agent.into() }
    }

    /// The agent opened this identity. False when it was already noted.
    pub fn opened(&mut self, name: &str) -> bool {
        if self.identities.iter().any(|n| n.eq_ignore_ascii_case(name)) {
            return false;
        }
        self.identities.push(name.to_string());
        true
    }
}

/// identity name -> agent, from the runs in progress (keyed by run id, so two runs in the same
/// identity do not clear each other when one ends).
pub fn agents_by_identity(runs: &HashMap<String, RunInfo>) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let mut ids: Vec<&String> = runs.keys().collect();
    ids.sort();
    for id in ids {
        let r = &runs[id];
        for name in &r.identities {
            out.entry(name.clone()).or_insert_with(|| r.agent.clone());
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core_api::HandoffKind;

    fn ident(id: &str, name: &str, last: Option<i64>) -> IdentityInfo {
        IdentityInfo { id: id.into(), name: name.into(), created_at: 1, last_used_at: last, groups: vec![] }
    }
    fn sess(id: &str, identity: &str) -> SessionInfo {
        SessionInfo {
            id: id.into(),
            identity: format!("id-{identity}"),
            identity_name: identity.into(),
            shown: false,
            url: None,
            title: None,
            opened_by: OpenedBy::Agent { name: None },
            in_use_by: None,
            needs_you: false,
            started_at: 1,
            runs: vec![],
        }
    }

    #[test]
    fn browser_views_status_host_and_order() {
        let ids = vec![ident("a", "Work", None), ident("b", "Shop", None), ident("c", "Travel", None), ident("d", "Home", None)];
        let mut work = sess("s1", "Work");
        work.identity = "a".into();
        work.url = Some("https://www.Mail.example:8443/inbox?x=1".into());
        let mut shop = sess("s2", "Shop");
        shop.needs_you = true;
        shop.started_at = 5;
        let mut travel = sess("s3", "Travel");
        travel.shown = true;
        travel.opened_by = OpenedBy::Person;
        travel.title = Some("  ".into());
        let mut home = sess("s4", "Home");
        home.opened_by = OpenedBy::Person;
        home.url = Some("about:blank".into());
        let mut agents = HashMap::new();
        agents.insert("home".to_string(), "Claude Code".to_string());
        let v = browser_views(&[travel, work, home, shop], &ids, None, &agents, &HashMap::new());
        let got: Vec<(&str, BrowserStatus)> = v.iter().map(|b| (b.identity_name.as_str(), b.status)).collect();
        assert_eq!(
            got,
            [("Shop", BrowserStatus::Needs), ("Work", BrowserStatus::Working), ("Home", BrowserStatus::Working), ("Travel", BrowserStatus::Open)]
        );
        assert_eq!(v[1].identity_id, "a");
        assert_eq!(v[1].host.as_deref(), Some("mail.example"));
        assert_eq!(v[2].agent.as_deref(), Some("Claude Code"));
        assert_eq!(v[2].host, None);
        assert_eq!(v[3].title, None);
        // a person's browser nobody drives, window hidden
        let mut idle = sess("s5", "Work");
        idle.opened_by = OpenedBy::Person;
        assert_eq!(browser_views(&[idle.clone()], &ids, None, &HashMap::new(), &HashMap::new())[0].status, BrowserStatus::Tucked);
        // an agent picked up the person's browser over MCP
        idle.in_use_by = Some("codex".into());
        let v = browser_views(&[idle], &ids, None, &HashMap::new(), &HashMap::new());
        assert_eq!((v[0].status, v[0].agent.as_deref()), (BrowserStatus::Working, Some("codex")));
    }

    #[test]
    fn display_host_keeps_web_pages_only() {
        assert_eq!(display_host("https://user:pw@www.example.com/a").as_deref(), Some("example.com"));
        assert_eq!(display_host("chrome://newtab"), None);
        assert_eq!(display_host("about:blank"), None);
    }

    #[test]
    fn derives_status_and_sorts_needs_first() {
        let ids = vec![ident("a", "Personal", Some(30)), ident("b", "Shop", Some(10)), ident("c", "Work", Some(20)), ident("d", "Old", Some(40))];
        let sessions = vec![sess("s1", "Work"), sess("s2", "Shop")];
        let h = HandoffNotice { session_id: "s1".into(), identity: String::new(), identity_name: String::new(), kind: HandoffKind::Login, host: "x".into(), note: None };
        let mut agents = HashMap::new();
        agents.insert("Shop".to_string(), "Codex".to_string());
        let crashed: HashSet<String> = ["d".to_string()].into();
        let v = identity_views(Inputs { identities: &ids, sessions: &sessions, handoff: Some(&h), agents: &agents, crashed: &crashed });
        let got: Vec<(&str, IdentityStatus)> = v.iter().map(|x| (x.name.as_str(), x.status)).collect();
        assert_eq!(
            got,
            [
                ("Work", IdentityStatus::Needs),
                ("Shop", IdentityStatus::Working),
                ("Old", IdentityStatus::Stopped),
                ("Personal", IdentityStatus::Idle)
            ]
        );
        assert_eq!(v[0].session_id.as_deref(), Some("s1"));
        assert_eq!(v[1].agent.as_deref(), Some("Codex"));
        assert_eq!(v[3].session_id, None);
    }

    #[test]
    fn identity_names_match_sessions_case_insensitively() {
        let ids = vec![ident("a", "Work", None)];
        let sessions = vec![sess("s1", "work")];
        let v = identity_views(Inputs { identities: &ids, sessions: &sessions, handoff: None, agents: &HashMap::new(), crashed: &HashSet::new() });
        assert_eq!(v[0].status, IdentityStatus::Working);
    }

    #[test]
    fn tones_are_stable_and_in_range() {
        assert_eq!(tone_of("abc"), tone_of("abc"));
        assert!(["a", "b", "c", "d", "e"].iter().all(|s| tone_of(s) < 3));
        let distinct: HashSet<u8> = ["a", "b", "c", "d", "e", "f"].iter().map(|s| tone_of(s)).collect();
        assert!(distinct.len() > 1);
    }

    #[test]
    fn runs_are_tracked_per_run_not_per_identity() {
        let mut runs = HashMap::new();
        runs.insert("r1".to_string(), RunInfo { identities: vec!["Work".into()], agent: "Claude Code".into() });
        runs.insert("r2".to_string(), RunInfo { identities: vec!["Work".into()], agent: "Claude Code".into() });
        runs.remove("r1");
        assert_eq!(agents_by_identity(&runs).get("Work").map(String::as_str), Some("Claude Code"));
        runs.remove("r2");
        assert!(agents_by_identity(&runs).is_empty());
    }

    #[test]
    fn only_identities_the_agent_opened_show_it() {
        // a run may use Work, Shop and Personal but has opened only Shop so far
        let mut run = RunInfo::new("Codex");
        let mut runs = HashMap::new();
        runs.insert("r1".to_string(), run.clone());
        assert!(agents_by_identity(&runs).is_empty(), "nothing opened yet");
        assert!(run.opened("Shop"));
        assert!(!run.opened("shop"));
        runs.insert("r1".to_string(), run.clone());
        let ids = [ident("w", "Work", None), ident("s", "Shop", None), ident("p", "Personal", None)];
        let sessions = [sess("s1", "Shop")];
        let agents = agents_by_identity(&runs);
        let rows = identity_views(Inputs { identities: &ids, sessions: &sessions, handoff: None, agents: &agents, crashed: &HashSet::new() });
        let row = |n: &str| rows.iter().find(|r| r.name == n).unwrap().clone();
        assert_eq!((row("Shop").status, row("Shop").agent.as_deref()), (IdentityStatus::Working, Some("Codex")));
        assert_eq!((row("Work").status, row("Work").agent), (IdentityStatus::Idle, None));
        assert_eq!(row("Personal").agent, None);
        assert!(run.opened("Work"));
        runs.insert("r1".to_string(), run);
        assert_eq!(agents_by_identity(&runs).len(), 2);
    }

    #[test]
    fn a_browser_names_the_runs_that_used_it_and_drops_unknown_keys() {
        let ids = vec![IdentityInfo { id: "id-Work".into(), name: "Work".into(), created_at: 0, last_used_at: None, groups: vec![] }];
        let mut s = sess("s1", "Work");
        s.runs = vec!["k1".into(), "other".into(), "k2".into()];
        let runs: HashMap<String, String> = [("k1".to_string(), "run-a".to_string()), ("k2".to_string(), "run-b".to_string())].into();
        let v = browser_views(&[s], &ids, None, &HashMap::new(), &runs);
        assert_eq!(v[0].run_ids, vec!["run-a".to_string(), "run-b".to_string()]);
        assert_eq!(serde_json::to_value(&v[0]).unwrap()["runIds"], serde_json::json!(["run-a", "run-b"]));
    }

    #[test]
    fn run_keys_keep_only_runs_going_or_named_by_an_open_browser() {
        let mut keys: HashMap<String, String> = [("k1", "r1"), ("k2", "r2"), ("k3", "r3")].iter().map(|(k, r)| (k.to_string(), r.to_string())).collect();
        let used = ["k1".to_string()].into_iter().collect();
        let going = ["r3".to_string()].into_iter().collect();
        prune_run_keys(&mut keys, &used, &going);
        let mut left: Vec<_> = keys.keys().cloned().collect();
        left.sort();
        assert_eq!(left, ["k1", "k3"]);
    }
}
