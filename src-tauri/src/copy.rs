//! Words the person sees for a handoff and in the tray. Wording follows design/brand.md.

use crate::core_api::{HandoffKind, HandoffNotice, HandoffResult};
use crate::i18n::{tr_in, tr_n_in};
use serde::Serialize;

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HandoffView {
    pub session_id: String,
    pub identity: String,
    pub agent: String,
    pub kind: HandoffKind,
    pub host: String,
    pub note: Option<String>,
    /// Card title, verb first.
    pub title: String,
    /// One sentence: who waits and what happens after.
    pub text: String,
    pub notify_title: String,
    pub notify_body: String,
    /// Main button: "Open the window", or "Review payment" for payments.
    pub primary: String,
    /// The window is up.
    pub opened: bool,
}

/// "www.linkedin.com" -> "linkedin.com"; None when there is no host.
pub fn site(host: &str) -> Option<String> {
    let h = host.split(':').next().unwrap_or("").trim();
    let h = h.strip_prefix("www.").unwrap_or(h);
    (!h.is_empty()).then(|| h.to_string())
}

fn capitalized(note: &str) -> String {
    let t = note.trim();
    let mut c = t.chars();
    match c.next() {
        Some(f) => f.to_uppercase().chain(c).collect(),
        None => String::new(),
    }
}

/// The card, toast and notification words for a handoff, in `lang`.
pub fn handoff_view(lang: &str, n: &HandoffNotice, identity: &str, agent: &str, opened: bool) -> HandoffView {
    let s = site(&n.host);
    let t = |key: &str| tr_in(lang, key, &[("site", s.as_deref().unwrap_or_default()), ("agent", agent)]);
    // a key that names the site, or its whole-sentence variant for no known site
    let ts = |with_site: &str, no_site: &str| t(if s.is_some() { with_site } else { no_site });
    let open = t("handoffCard.open");
    let note = n.note.as_deref().map(capitalized).filter(|x| !x.is_empty());
    let (title, text, notify_title, notify_body, primary) = match n.kind {
        HandoffKind::Login => (
            ts("handoffCard.login.title", "handoffCard.login.titleNoSite"),
            t("handoffCard.login.text"),
            t("handoffCard.login.notifyTitle"),
            ts("handoffCard.login.notifyBody", "handoffCard.login.notifyBodyNoSite"),
            open,
        ),
        HandoffKind::Captcha => (
            ts("handoffCard.captcha.title", "handoffCard.captcha.titleNoSite"),
            t("handoffCard.captcha.text"),
            ts("handoffCard.needsYouOn", "handoffCard.needsYouOnNoSite"),
            t("handoffCard.captcha.notifyBody"),
            open,
        ),
        HandoffKind::Payment => (
            ts("handoffCard.payment.title", "handoffCard.payment.titleNoSite"),
            t("handoffCard.payment.text"),
            ts("handoffCard.needsYouOn", "handoffCard.needsYouOnNoSite"),
            t("handoffCard.payment.notifyBody"),
            t("handoffCard.payment.primary"),
        ),
        HandoffKind::Posting => (
            ts("handoffCard.posting.title", "handoffCard.posting.titleNoSite"),
            t("handoffCard.posting.text"),
            ts("handoffCard.posting.notifyTitle", "handoffCard.posting.notifyTitleNoSite"),
            t("handoffCard.posting.notifyBody"),
            t("handoffCard.posting.primary"),
        ),
        HandoffKind::SignIn => return signin_view(lang),
        HandoffKind::Manual => {
            let title = match &note {
                Some(n) => {
                    let n = n.trim_end_matches(['.', '\u{3002}']);
                    if n.chars().count() > 64 {
                        format!("{}…", n.chars().take(63).collect::<String>().trim_end())
                    } else {
                        n.to_string()
                    }
                }
                None => ts("handoffCard.manual.title", "handoffCard.manual.titleNoSite"),
            };
            (
                title,
                t("handoffCard.manual.text"),
                ts("handoffCard.needsYouOn", "handoffCard.needsYouOnNoSite"),
                match &note {
                    Some(n) => crate::task_copy::sentence(lang, n),
                    None => t("handoffCard.manual.notifyBody"),
                },
                open,
            )
        }
    };
    HandoffView {
        session_id: n.session_id.clone(),
        identity: identity.to_string(),
        agent: agent.to_string(),
        kind: n.kind,
        host: s.unwrap_or_default(),
        note: n.note.clone(),
        title,
        text,
        notify_title,
        notify_body,
        primary,
        opened,
    }
}

/// An agent wants to open a browser while nobody is signed in to Burrowser. Shown like a
/// handoff (banner, toast); its button brings up the sign-in sheet in the main window.
pub fn signin_view(lang: &str) -> HandoffView {
    let text = tr_in(lang, "handoffCard.signin.text", &[]);
    let title = tr_in(lang, "handoffCard.signin.title", &[]);
    HandoffView {
        session_id: String::new(),
        identity: String::new(),
        agent: tr_in(lang, "handoffCard.yourAgent", &[]),
        kind: HandoffKind::SignIn,
        host: String::new(),
        note: None,
        title: title.clone(),
        text: text.clone(),
        notify_title: title,
        notify_body: text,
        primary: tr_in(lang, "handoffCard.signin.primary", &[]),
        opened: false,
    }
}

/// The main window's toast when a handoff ends (same shape as `bw://notice`).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct HandedBack {
    pub tone: &'static str,
    pub title: String,
    pub body: String,
}

/// A handoff that ended, before it is put in words (the words follow the language at the time
/// it is said).
#[derive(Debug, Clone, PartialEq)]
pub struct HandBack {
    pub agent: String,
    pub result: Option<HandoffResult>,
    pub error: Option<String>,
    /// Its window's hide was seen.
    pub tucked: bool,
}

impl HandBack {
    pub fn words(&self, lang: &str) -> HandedBack {
        handed_back(lang, &self.agent, self.result, self.error.as_deref(), self.tucked)
    }
}

/// Says what happened, and that the window is tucked away only when `tucked` (its hide was seen).
pub fn handed_back(lang: &str, agent: &str, result: Option<HandoffResult>, error: Option<&str>, tucked: bool) -> HandedBack {
    let t = |key: &str| tr_in(lang, key, &[("agent", agent)]);
    let title = t("handoffCard.back.title");
    if error.is_some() {
        return HandedBack { tone: "error", title, body: t("handoffCard.back.error") };
    }
    let (plain, with_tucked) = match result {
        Some(HandoffResult::Timeout) => ("handoffCard.back.timeout", "handoffCard.back.timeoutTucked"),
        Some(HandoffResult::Closed) => return HandedBack { tone: "success", title, body: t("handoffCard.back.closed") },
        Some(HandoffResult::Cancelled) => ("handoffCard.back.cancelled", "handoffCard.back.cancelledTucked"),
        Some(HandoffResult::Resolved) | None => ("handoffCard.back.done", "handoffCard.back.doneTucked"),
    };
    HandedBack { tone: "success", title, body: t(if tucked { with_tucked } else { plain }) }
}

/// Tray tooltip and status line.
pub fn tray_status(lang: &str, needs_you: bool, working_agents: usize) -> String {
    match (needs_you, working_agents) {
        (true, _) => tr_in(lang, "tray.status.needsYou", &[]),
        (false, 0) => tr_in(lang, "tray.status.quiet", &[]),
        (false, n) => tr_n_in(lang, "tray.status.working", n as i64, &[]),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notice(kind: HandoffKind, host: &str, note: Option<&str>) -> HandoffNotice {
        HandoffNotice { session_id: "s1".into(), identity: String::new(), identity_name: String::new(), kind, host: host.into(), note: note.map(str::to_string) }
    }

    #[test]
    fn site_drops_www_and_handles_empty() {
        assert_eq!(site("www.linkedin.com").as_deref(), Some("linkedin.com"));
        assert_eq!(site("store.example.com:8443").as_deref(), Some("store.example.com"));
        assert_eq!(site(""), None);
    }

    #[test]
    fn login_copy() {
        let v = handoff_view("en", &notice(HandoffKind::Login, "www.linkedin.com", None), "Work", "Claude Code", false);
        assert_eq!(v.title, "Sign in to linkedin.com");
        assert_eq!(v.text, "Claude Code is waiting on you. Sign in in the window, then hand it back.");
        assert_eq!(v.notify_title, "Claude Code needs you to sign in");
        assert_eq!(v.notify_body, "linkedin.com asked you to sign in. Your agent is waiting.");
        assert_eq!(v.primary, "Open the window");
        assert_eq!(v.identity, "Work");
    }

    #[test]
    fn handed_back_only_claims_tucked_when_seen() {
        let v = handed_back("en", "Claude Code", Some(HandoffResult::Resolved), None, true);
        assert_eq!(v.title, "Handed back to Claude Code");
        assert_eq!(v.body, "Done. The window is tucked away.");
        assert_eq!(handed_back("en", "Codex", Some(HandoffResult::Resolved), None, false).body, "Done.");
        assert_eq!(handed_back("en", "Codex", Some(HandoffResult::Timeout), None, false).body, "Timed out waiting for you.");
        assert_eq!(handed_back("en", "Codex", Some(HandoffResult::Closed), None, true).body, "The window was closed.");
        assert_eq!(handed_back("en", "Codex", Some(HandoffResult::Cancelled), None, true).body, "Codex stopped waiting. The window is tucked away.");
        assert_eq!(handed_back("en", "Codex", None, Some("hide failed"), false).tone, "error");
    }

    #[test]
    fn posting_copy_says_the_person_posts() {
        let v = handoff_view("en", &notice(HandoffKind::Posting, "www.reddit.com", None), "Work", "Claude Code", false);
        assert_eq!(v.title, "Post on reddit.com yourself");
        assert_eq!(v.notify_title, "Claude Code needs you to post on reddit.com");
        assert!(v.text.contains("Nothing goes out until you do."));
        assert_eq!(v.primary, "Review post");
    }

    #[test]
    fn payment_copy_names_the_consequence() {
        let v = handoff_view("en", &notice(HandoffKind::Payment, "store.example.com", None), "Shop", "Codex", false);
        assert_eq!(v.title, "Confirm a payment on store.example.com");
        assert_eq!(v.text, "Confirm this payment yourself. Nothing is paid until you do.");
        assert_eq!(v.notify_title, "Codex needs you on store.example.com");
        assert_eq!(v.primary, "Review payment");
    }

    #[test]
    fn captcha_copy() {
        let v = handoff_view("en", &notice(HandoffKind::Captcha, "example.com", None), "Work", "Claude Code", true);
        assert_eq!(v.title, "Solve the check on example.com");
        assert_eq!(v.notify_body, "Solve the check in the window. Your agent is waiting.");
        assert!(v.opened);
    }

    #[test]
    fn manual_copy_uses_the_agents_reason() {
        let v = handoff_view(
            "en",
            &notice(HandoffKind::Manual, "www.linkedin.com", Some("sign in to LinkedIn so I can read your messages.")),
            "Work",
            "Claude Code",
            false,
        );
        assert_eq!(v.title, "Sign in to LinkedIn so I can read your messages");
        assert_eq!(v.notify_body, "Sign in to LinkedIn so I can read your messages.");
        let long = "a".repeat(120);
        let v = handoff_view("en", &notice(HandoffKind::Manual, "x.com", Some(&long)), "W", "A", false);
        assert!(v.title.chars().count() <= 64);
        assert!(v.title.ends_with('…'));
        let v = handoff_view("en", &notice(HandoffKind::Manual, "x.com", None), "W", "A", false);
        assert_eq!(v.title, "Take over on x.com");
        assert_eq!(v.notify_body, "A is waiting on you.");
    }

    #[test]
    fn no_known_site_has_its_own_sentences() {
        let v = handoff_view("en", &notice(HandoffKind::Login, "", None), "Work", "Codex", false);
        assert_eq!(v.title, "Sign in to this site");
        assert_eq!(v.notify_body, "This site asked you to sign in. Your agent is waiting.");
        assert_eq!(v.host, "");
        let v = handoff_view("en", &notice(HandoffKind::Captcha, "", None), "Work", "Codex", false);
        assert_eq!(v.title, "Solve the check on this site");
        assert_eq!(v.notify_title, "Codex needs you on this site");
        let v = handoff_view("en", &notice(HandoffKind::Posting, "", None), "Work", "Codex", false);
        assert_eq!(v.title, "Post on this site yourself");
        assert_eq!(v.notify_title, "Codex needs you to post on this site");
        assert_eq!(handoff_view("en", &notice(HandoffKind::Payment, "", None), "W", "A", false).title, "Confirm a payment on this site");
        assert_eq!(handoff_view("en", &notice(HandoffKind::Manual, "", None), "W", "A", false).title, "Take over on this site");
    }

    #[test]
    fn signin_copy_has_no_session_and_asks_to_sign_in() {
        let v = signin_view("en");
        assert_eq!(v.kind, HandoffKind::SignIn);
        assert_eq!(v.session_id, "");
        assert_eq!(v.title, "Sign in to Burrowser");
        assert_eq!(v.notify_body, "Sign in to Burrowser so your agent can open a browser.");
        assert_eq!(v.primary, "Sign in");
        assert_eq!(serde_json::to_value(v.kind).unwrap(), "signin");
    }

    #[test]
    fn tray_status_lines() {
        assert_eq!(tray_status("en", true, 2), "Burrowser needs you");
        assert_eq!(tray_status("en", false, 0), "Burrowser: all quiet");
        assert_eq!(tray_status("en", false, 1), "Burrowser: 1 agent working");
        assert_eq!(tray_status("en", false, 3), "Burrowser: 3 agents working");
    }
}
