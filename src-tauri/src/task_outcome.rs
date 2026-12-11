//! Folds one scheduled agent run into a final result: the agent's own events plus the core's
//! handoff events decide between Done, NeedsYou, Failed and Stopped.

use crate::core_api::{CoreEvent, HandoffKind, HandoffNotice, HandoffResult};
use crate::tasks::RunOutcome;
use burrowser_agents::ChatEvent;

/// Longest summary kept, in characters (a trailing `…` is added when cut).
pub const SUMMARY_MAX: usize = 600;
/// Longest failure reason kept, in characters.
const REASON_MAX: usize = 200;

/// The folded result of one run.
#[derive(Debug, Clone, PartialEq)]
pub struct Folded {
    pub outcome: RunOutcome,
    pub summary: Option<String>,
    pub agent_session: Option<String>,
    pub cost_usd: Option<f64>,
    /// Files the browser downloaded for the run, oldest first.
    pub downloads: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HandoffState {
    /// Started, no end seen yet.
    Active,
    Resolved,
    /// Timeout, Cancelled, Closed, or the handoff failed with an error.
    Unresolved,
}

struct Tracked {
    notice: HandoffNotice,
    state: HandoffState,
}

struct DoneInfo {
    ok: bool,
    result: Option<String>,
    error: Option<String>,
}

/// Collects events of one run; call [`OutcomeFolder::finish`] when it is over.
pub struct OutcomeFolder {
    /// Kept for the caller's scope; the folding rules do not use it.
    #[allow(dead_code)]
    scope_names: Vec<String>,
    opened: Vec<String>,
    handoffs: Vec<Tracked>,
    init_session: Option<String>,
    done: Option<DoneInfo>,
    done_session: Option<String>,
    cost_usd: Option<f64>,
    downloads: Vec<String>,
}

impl OutcomeFolder {
    pub fn new(scope_names: Vec<String>) -> Self {
        Self {
            scope_names,
            opened: Vec::new(),
            handoffs: Vec::new(),
            init_session: None,
            done: None,
            done_session: None,
            cost_usd: None,
            downloads: Vec::new(),
        }
    }

    pub fn chat(&mut self, ev: &ChatEvent) {
        match ev {
            ChatEvent::Init { session_id, .. } => {
                if session_id.is_some() {
                    self.init_session = session_id.clone();
                }
            }
            ChatEvent::Done { ok, result, error, cost_usd, session_id, .. } => {
                self.done = Some(DoneInfo { ok: *ok, result: result.clone(), error: error.clone() });
                self.done_session = session_id.clone();
                self.cost_usd = *cost_usd;
            }
            ChatEvent::Download { path } if !self.downloads.contains(path) => self.downloads.push(path.clone()),
            _ => {}
        }
    }

    /// Records that this run opened (or reused) the identity's browser.
    pub fn opened(&mut self, identity_name: &str) {
        if !self.opened.iter().any(|n| n.eq_ignore_ascii_case(identity_name)) {
            self.opened.push(identity_name.to_string());
        }
    }

    pub fn core(&mut self, ev: &CoreEvent) {
        match ev {
            CoreEvent::HandoffStarted { notice } => {
                self.handoffs.push(Tracked { notice: notice.clone(), state: HandoffState::Active });
            }
            CoreEvent::HandoffEnded { session_id, result, .. } => {
                let state = match result {
                    Some(HandoffResult::Resolved) => HandoffState::Resolved,
                    _ => HandoffState::Unresolved,
                };
                if let Some(t) = self
                    .handoffs
                    .iter_mut()
                    .rev()
                    .find(|t| t.notice.session_id == *session_id && t.state == HandoffState::Active)
                {
                    t.state = state;
                }
            }
            _ => {}
        }
    }

    /// `handoff_still_active`: the caller says a handoff is still waiting on the person.
    /// A handoff that started but never ended only counts when this is true.
    /// Only the latest handoff of each identity counts: one resolved after an unresolved one
    /// means the person took care of it.
    /// `lang`: the language of a failure reason Burrowser words itself.
    pub fn finish(self, handoff_still_active: bool, lang: &str) -> Folded {
        let mut seen: Vec<&str> = Vec::new();
        let needs_you = self
            .handoffs
            .iter()
            .rev()
            .filter(|t| self.opened.iter().any(|n| n.eq_ignore_ascii_case(&t.notice.identity_name)))
            .filter(|t| {
                let name = t.notice.identity_name.as_str();
                if seen.iter().any(|s| s.eq_ignore_ascii_case(name)) {
                    return false;
                }
                seen.push(name);
                true
            })
            .find(|t| match t.state {
                HandoffState::Resolved => false,
                HandoffState::Unresolved => true,
                HandoffState::Active => handoff_still_active,
            })
            .map(|t| {
                let host = t.notice.host.trim();
                RunOutcome::NeedsYou {
                    kind: kind_name(t.notice.kind).to_string(),
                    identity: t.notice.identity_name.clone(),
                    site: (!host.is_empty()).then(|| host.to_string()),
                    note: t.notice.note.as_deref().map(str::trim).filter(|n| !n.is_empty()).map(str::to_string),
                    permission: None,
                }
            });

        let stopped = self
            .done
            .as_ref()
            .is_some_and(|d| !d.ok && d.error.as_deref().map(str::trim) == Some("Stopped"));

        let outcome = if stopped {
            RunOutcome::Stopped
        } else if let Some(n) = needs_you {
            n
        } else {
            match &self.done {
                Some(d) if d.ok => RunOutcome::Done,
                Some(d) => RunOutcome::Failed { reason: reason_of(lang, d.error.as_deref()) },
                None => RunOutcome::Failed { reason: no_reason(lang) },
            }
        };

        let summary = self.done.as_ref().and_then(|d| d.result.as_deref()).and_then(summarize);
        Folded {
            outcome,
            summary,
            agent_session: self.done_session.or(self.init_session),
            cost_usd: self.cost_usd,
            downloads: self.downloads,
        }
    }
}

fn kind_name(k: HandoffKind) -> &'static str {
    match k {
        HandoffKind::Captcha => "captcha",
        HandoffKind::Payment => "payment",
        HandoffKind::Login => "login",
        HandoffKind::Manual => "manual",
        HandoffKind::Posting => "posting",
        HandoffKind::SignIn => "signin",
    }
}

fn summarize(s: &str) -> Option<String> {
    let s = s.trim();
    if s.is_empty() {
        return None;
    }
    match s.char_indices().nth(SUMMARY_MAX) {
        None => Some(s.to_string()),
        Some((i, _)) => Some(format!("{}…", &s[..i])),
    }
}

fn no_reason(lang: &str) -> String {
    crate::i18n::tr_in(lang, "taskNotice.noReason", &[])
}

fn reason_of(lang: &str, error: Option<&str>) -> String {
    let line = error.and_then(|e| e.lines().map(str::trim).find(|l| !l.is_empty()));
    match line {
        None => no_reason(lang),
        Some(l) => l.chars().take(REASON_MAX).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notice(session: &str, identity: &str, kind: HandoffKind, host: &str) -> HandoffNotice {
        HandoffNotice {
            session_id: session.into(),
            identity: format!("id-{identity}"),
            identity_name: identity.into(),
            kind,
            host: host.into(),
            note: None,
        }
    }

    fn started(n: HandoffNotice) -> CoreEvent {
        CoreEvent::HandoffStarted { notice: n }
    }

    fn ended(session: &str, result: Option<HandoffResult>) -> CoreEvent {
        CoreEvent::HandoffEnded { session_id: session.into(), result, error: None }
    }

    fn done(ok: bool, result: Option<&str>, error: Option<&str>) -> ChatEvent {
        ChatEvent::Done {
            ok,
            result: result.map(Into::into),
            error: error.map(Into::into),
            cost_usd: Some(0.5),
            duration_ms: None,
            session_id: Some("done-sess".into()),
        }
    }

    fn init(session: Option<&str>) -> ChatEvent {
        ChatEvent::Init { session_id: session.map(Into::into), model: None, mcp_ok: None }
    }

    fn needs(kind: &str, identity: &str, site: Option<&str>) -> RunOutcome {
        RunOutcome::NeedsYou { kind: kind.into(), identity: identity.into(), site: site.map(Into::into), note: None, permission: None }
    }

    #[test]
    fn the_runs_downloads_are_kept_in_order_once_each() {
        let mut f = OutcomeFolder::new(vec![]);
        let a = "/p/My Project \u{9879}/downloads/a b.pdf";
        f.chat(&ChatEvent::Download { path: a.into() });
        f.chat(&ChatEvent::Download { path: "/p/x/downloads/c.csv".into() });
        f.chat(&ChatEvent::Download { path: a.into() });
        f.chat(&done(true, None, None));
        assert_eq!(f.finish(false, "en").downloads, vec![a.to_string(), "/p/x/downloads/c.csv".to_string()]);
    }

    #[test]
    fn done_ok_gives_summary() {
        let mut f = OutcomeFolder::new(vec![]);
        f.chat(&init(Some("init-sess")));
        f.chat(&done(true, Some("  Found 3 messages.  "), None));
        let r = f.finish(false, "en");
        assert_eq!(r.outcome, RunOutcome::Done);
        assert_eq!(r.summary.as_deref(), Some("Found 3 messages."));
        assert_eq!(r.agent_session.as_deref(), Some("done-sess"));
        assert_eq!(r.cost_usd, Some(0.5));
    }

    #[test]
    fn agent_session_falls_back_to_init() {
        let mut f = OutcomeFolder::new(vec![]);
        f.chat(&init(Some("init-sess")));
        f.chat(&ChatEvent::Done {
            ok: true,
            result: None,
            error: None,
            cost_usd: None,
            duration_ms: None,
            session_id: None,
        });
        let r = f.finish(false, "en");
        assert_eq!(r.agent_session.as_deref(), Some("init-sess"));
        assert_eq!(r.summary, None);
    }

    #[test]
    fn summary_is_truncated_on_char_boundary() {
        let mut f = OutcomeFolder::new(vec![]);
        f.chat(&done(true, Some(&"é".repeat(SUMMARY_MAX + 10)), None));
        let s = f.finish(false, "en").summary.unwrap();
        assert_eq!(s.chars().count(), SUMMARY_MAX + 1);
        assert!(s.ends_with('…'));
        let mut f = OutcomeFolder::new(vec![]);
        f.chat(&done(true, Some(&"a".repeat(SUMMARY_MAX)), None));
        assert_eq!(f.finish(false, "en").summary.unwrap().chars().count(), SUMMARY_MAX);
    }

    #[test]
    fn empty_result_gives_no_summary() {
        let mut f = OutcomeFolder::new(vec![]);
        f.chat(&done(true, Some("  \n"), None));
        assert_eq!(f.finish(false, "en").summary, None);
    }

    #[test]
    fn handoff_timeout_gives_needs_you() {
        let mut f = OutcomeFolder::new(vec![]);
        f.opened("Work");
        f.core(&started(notice("s1", "Work", HandoffKind::Login, "linkedin.com")));
        f.core(&ended("s1", Some(HandoffResult::Timeout)));
        f.chat(&done(true, Some("all done"), None));
        let r = f.finish(false, "en");
        assert_eq!(r.outcome, needs("login", "Work", Some("linkedin.com")));
        assert_eq!(r.summary.as_deref(), Some("all done"));
    }

    #[test]
    fn posting_blocked_gives_needs_you() {
        let mut f = OutcomeFolder::new(vec![]);
        f.opened("work");
        f.core(&started(notice("s1", "Work", HandoffKind::Posting, "")));
        f.core(&ended("s1", Some(HandoffResult::Timeout)));
        f.chat(&done(true, None, None));
        assert_eq!(f.finish(false, "en").outcome, needs("posting", "Work", None));
    }

    #[test]
    fn closed_cancelled_and_failed_handoffs_are_unresolved() {
        for result in [Some(HandoffResult::Closed), Some(HandoffResult::Cancelled), None] {
            let mut f = OutcomeFolder::new(vec![]);
            f.opened("Work");
            f.core(&started(notice("s1", "Work", HandoffKind::Captcha, "x.com")));
            f.core(&ended("s1", result));
            f.chat(&done(true, None, None));
            assert_eq!(f.finish(false, "en").outcome, needs("captcha", "Work", Some("x.com")));
        }
    }

    #[test]
    fn resolved_handoff_does_not_count() {
        let mut f = OutcomeFolder::new(vec![]);
        f.opened("Work");
        f.core(&started(notice("s1", "Work", HandoffKind::Login, "x.com")));
        f.core(&ended("s1", Some(HandoffResult::Resolved)));
        f.chat(&done(true, None, None));
        assert_eq!(f.finish(false, "en").outcome, RunOutcome::Done);
    }

    #[test]
    fn last_unresolved_handoff_wins() {
        let mut f = OutcomeFolder::new(vec![]);
        f.opened("Work");
        f.opened("Shop");
        f.core(&started(notice("s1", "Work", HandoffKind::Login, "a.com")));
        f.core(&ended("s1", Some(HandoffResult::Timeout)));
        f.core(&started(notice("s2", "Shop", HandoffKind::Payment, "b.com")));
        f.core(&ended("s2", Some(HandoffResult::Timeout)));
        f.chat(&done(true, None, None));
        assert_eq!(f.finish(false, "en").outcome, needs("payment", "Shop", Some("b.com")));
    }

    #[test]
    fn a_later_resolved_handoff_on_the_same_identity_wins() {
        let mut f = OutcomeFolder::new(vec![]);
        f.opened("Work");
        f.core(&started(notice("s1", "Work", HandoffKind::Login, "a.com")));
        f.core(&ended("s1", Some(HandoffResult::Timeout)));
        f.core(&started(notice("s1", "work", HandoffKind::Login, "a.com")));
        f.core(&ended("s1", Some(HandoffResult::Resolved)));
        f.chat(&done(true, None, None));
        assert_eq!(f.finish(false, "en").outcome, RunOutcome::Done);
        // and the other way round it still needs the person
        let mut f = OutcomeFolder::new(vec![]);
        f.opened("Work");
        f.core(&started(notice("s1", "Work", HandoffKind::Login, "a.com")));
        f.core(&ended("s1", Some(HandoffResult::Resolved)));
        f.core(&started(notice("s1", "Work", HandoffKind::Captcha, "a.com")));
        f.core(&ended("s1", Some(HandoffResult::Timeout)));
        f.chat(&done(true, None, None));
        assert_eq!(f.finish(false, "en").outcome, needs("captcha", "Work", Some("a.com")));
    }

    #[test]
    fn the_agents_note_is_kept() {
        let mut f = OutcomeFolder::new(vec![]);
        f.opened("Shop");
        let mut n = notice("s1", "Shop", HandoffKind::Manual, "store.example");
        n.note = Some("  Pick the delivery slot  ".into());
        f.core(&started(n));
        f.core(&ended("s1", Some(HandoffResult::Timeout)));
        f.chat(&done(true, None, None));
        assert_eq!(
            f.finish(false, "en").outcome,
            RunOutcome::NeedsYou {
                kind: "manual".into(),
                identity: "Shop".into(),
                site: Some("store.example".into()),
                note: Some("Pick the delivery slot".into()),
                permission: None,
            }
        );
    }

    #[test]
    fn other_identity_ignored() {
        let mut f = OutcomeFolder::new(vec![]);
        f.opened("Work");
        f.core(&started(notice("s9", "Shop", HandoffKind::Payment, "shop.com")));
        f.core(&ended("s9", Some(HandoffResult::Timeout)));
        f.chat(&done(true, None, None));
        assert_eq!(f.finish(true, "en").outcome, RunOutcome::Done);
    }

    #[test]
    fn active_handoff_at_end() {
        let mut f = OutcomeFolder::new(vec![]);
        f.opened("Work");
        f.core(&started(notice("s1", "Work", HandoffKind::Manual, "x.com")));
        f.chat(&done(true, None, None));
        assert_eq!(f.finish(true, "en").outcome, needs("manual", "Work", Some("x.com")));
    }

    #[test]
    fn active_flag_without_notice_is_ignored() {
        let mut f = OutcomeFolder::new(vec![]);
        f.opened("Work");
        f.chat(&done(true, None, None));
        assert_eq!(f.finish(true, "en").outcome, RunOutcome::Done);
    }

    #[test]
    fn stopped() {
        let mut f = OutcomeFolder::new(vec![]);
        f.chat(&done(false, None, Some("Stopped")));
        assert_eq!(f.finish(false, "en").outcome, RunOutcome::Stopped);
    }

    #[test]
    fn failed_plain_reason() {
        let mut f = OutcomeFolder::new(vec![]);
        let long = "x".repeat(300);
        f.chat(&done(false, None, Some(&format!("\n  {long}\nsecond line"))));
        match f.finish(false, "en").outcome {
            RunOutcome::Failed { reason } => assert_eq!(reason, "x".repeat(200)),
            o => panic!("unexpected {o:?}"),
        }
        for e in [None, Some("  \n ")] {
            let mut f = OutcomeFolder::new(vec![]);
            f.chat(&done(false, None, e));
            assert_eq!(
                f.finish(false, "en").outcome,
                RunOutcome::Failed { reason: "The agent stopped without saying why.".into() }
            );
        }
    }

    #[test]
    fn no_done_is_failed() {
        let mut f = OutcomeFolder::new(vec![]);
        f.chat(&init(None));
        assert_eq!(
            f.finish(false, "en").outcome,
            RunOutcome::Failed { reason: "The agent stopped without saying why.".into() }
        );
    }
}
