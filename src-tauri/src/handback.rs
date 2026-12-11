//! Follows handoffs from start to the "Handed back" notice. Pure state, so the timing rules are
//! testable: every end gives one notice, and "The window is tucked away" is only said once the
//! hide of that window was seen. Each handoff gets its own id, so a late timer for an earlier
//! handoff never touches a newer one on the same session.

use crate::copy::HandBack;
use crate::core_api::HandoffResult;
use std::collections::{HashMap, HashSet};

#[derive(Debug, Clone)]
struct Tracked {
    id: u64,
    agent: String,
    /// A PresenceChanged shown=false arrived for its window since the handoff started.
    tucked: bool,
    /// The handoff ended while its window was still up; waiting for the hide.
    ended: Option<(Option<HandoffResult>, Option<String>)>,
}

impl Tracked {
    fn notice(&self) -> HandBack {
        let (result, error) = self.ended.clone().unwrap_or_default();
        HandBack { agent: self.agent.clone(), result, error, tucked: self.tucked }
    }
}

/// What to do after a handoff ended.
#[derive(Debug, PartialEq)]
pub enum Ended {
    /// Say it now.
    Now(HandBack),
    /// The window is still up: call `waited(session, id)` after a short wait.
    Wait(u64),
    /// Not a handoff this tracker saw start.
    Unknown,
}

#[derive(Debug, Default)]
pub struct HandoffTracker {
    next: u64,
    /// By session id; at most one handoff per session is active at a time.
    live: HashMap<String, Tracked>,
}

impl HandoffTracker {
    /// A handoff started. An earlier one on the same session still waiting for its hide is said
    /// now, without claiming the window was tucked away.
    pub fn started(&mut self, session: &str, agent: &str) -> Option<HandBack> {
        self.next += 1;
        let t = Tracked { id: self.next, agent: agent.to_string(), tucked: false, ended: None };
        let old = self.live.insert(session.to_string(), t)?;
        old.ended.is_some().then(|| Tracked { tucked: false, ..old }.notice())
    }

    pub fn presence(&mut self, session: &str, shown: bool) -> Option<HandBack> {
        let t = self.live.get_mut(session)?;
        t.tucked = !shown;
        if shown || t.ended.is_none() {
            return None;
        }
        self.live.remove(session).map(|t| t.notice())
    }

    /// The window closed. A handoff that has not ended yet gets its own HandoffEnded next.
    pub fn closed(&mut self, session: &str) -> Option<HandBack> {
        let t = self.live.get_mut(session)?;
        t.tucked = false;
        t.ended.as_ref()?;
        let t = self.live.remove(session)?;
        Some(HandBack { agent: t.agent, result: Some(HandoffResult::Closed), error: None, tucked: false })
    }

    /// `up`: the window is shown right now.
    pub fn ended(&mut self, session: &str, result: Option<HandoffResult>, error: Option<String>, up: bool) -> Ended {
        let Some(t) = self.live.get_mut(session) else { return Ended::Unknown };
        t.ended = Some((result, error));
        if t.tucked || !up || result == Some(HandoffResult::Closed) {
            return Ended::Now(self.live.remove(session).unwrap().notice());
        }
        Ended::Wait(t.id)
    }

    /// The wait after `ended` is over: say it, unless that handoff was already said or replaced.
    pub fn waited(&mut self, session: &str, id: u64) -> Option<HandBack> {
        match self.live.get(session) {
            Some(t) if t.id == id && t.ended.is_some() => self.live.remove(session).map(|t| t.notice()),
            _ => None,
        }
    }

    /// Events were missed: forget handoffs whose window is gone.
    pub fn resync(&mut self, alive: &HashSet<String>) {
        self.live.retain(|id, _| alive.contains(id));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use HandoffResult::*;

    #[test]
    fn hide_before_end_says_tucked() {
        let mut t = HandoffTracker::default();
        t.started("s", "Codex");
        assert_eq!(t.presence("s", true), None);
        assert_eq!(t.presence("s", false), None);
        let Ended::Now(n) = t.ended("s", Some(Resolved), None, false) else { panic!() };
        assert_eq!(n.words("en").body, "Done. The window is tucked away.");
    }

    #[test]
    fn never_shown_is_neutral() {
        let mut t = HandoffTracker::default();
        t.started("s", "Codex");
        let Ended::Now(n) = t.ended("s", Some(Timeout), None, false) else { panic!() };
        assert_eq!(n.words("en").body, "Timed out waiting for you.");
    }

    #[test]
    fn hide_after_end_says_tucked_once() {
        let mut t = HandoffTracker::default();
        t.started("s", "Codex");
        t.presence("s", true);
        let Ended::Wait(id) = t.ended("s", Some(Resolved), None, true) else { panic!() };
        assert_eq!(t.presence("s", false).unwrap().words("en").body, "Done. The window is tucked away.");
        assert_eq!(t.waited("s", id), None);
    }

    #[test]
    fn no_hide_within_wait_is_neutral() {
        let mut t = HandoffTracker::default();
        t.started("s", "Codex");
        t.presence("s", true);
        let Ended::Wait(id) = t.ended("s", Some(Resolved), None, true) else { panic!() };
        assert_eq!(t.waited("s", id).unwrap().words("en").body, "Done.");
    }

    #[test]
    fn late_timer_does_not_touch_a_new_handoff_on_the_same_session() {
        let mut t = HandoffTracker::default();
        t.started("s", "Codex");
        t.presence("s", true);
        let Ended::Wait(old) = t.ended("s", Some(Resolved), None, true) else { panic!() };
        // the next handoff starts on the same window before the hide: the first one is said now
        assert_eq!(t.started("s", "Claude Code").unwrap().words("en").body, "Done.");
        assert_eq!(t.waited("s", old), None);
        // the new one is still tracked and ends on its own
        t.presence("s", false);
        let Ended::Now(n) = t.ended("s", Some(Resolved), None, false) else { panic!() };
        assert_eq!(n.words("en").title, "Handed back to Claude Code");
        assert_eq!(n.words("en").body, "Done. The window is tucked away.");
    }

    #[test]
    fn close_while_waiting_says_closed() {
        let mut t = HandoffTracker::default();
        t.started("s", "Codex");
        t.presence("s", true);
        let Ended::Wait(id) = t.ended("s", Some(Resolved), None, true) else { panic!() };
        assert_eq!(t.closed("s").unwrap().words("en").body, "The window was closed.");
        assert_eq!(t.waited("s", id), None);
    }

    #[test]
    fn close_before_end_waits_for_the_end() {
        let mut t = HandoffTracker::default();
        t.started("s", "Codex");
        assert_eq!(t.closed("s"), None);
        let Ended::Now(n) = t.ended("s", Some(Closed), None, false) else { panic!() };
        assert_eq!(n.words("en").body, "The window was closed.");
        assert_eq!(t.ended("s", Some(Closed), None, false), Ended::Unknown);
    }
}
