//! The words of the system notification sent when a task run ends.

use crate::tasks::{RunOutcome, RunRecord, Task};
use burrowser_core::mcp::PermissionRequest;
use crate::i18n::tr_in;
use chrono::{Local, TimeZone};
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

/// Most characters of a summary shown in a notification.
const BODY_CHARS: usize = 180;

/// The first `max` characters of `s`, with a single "…" when something was cut.
pub fn clip(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_string(),
    }
}

/// An agent's Markdown as plain text, one line per block: notifications show the marks as written.
fn plain(md: &str) -> String {
    let mut out = String::new();
    let new_line = |out: &mut String| {
        if !out.is_empty() && !out.ends_with('\n') && !out.ends_with("\n- ") && out != "- " {
            out.push('\n');
        }
    };
    for e in Parser::new_ext(md, Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS) {
        match e {
            Event::Text(t) | Event::Code(t) => out.push_str(&t),
            Event::SoftBreak | Event::HardBreak => out.push('\n'),
            Event::Start(Tag::Item) => {
                new_line(&mut out);
                out.push_str("- ");
            }
            Event::Start(Tag::Paragraph | Tag::Heading { .. } | Tag::CodeBlock(_) | Tag::TableHead | Tag::TableRow) => new_line(&mut out),
            Event::End(TagEnd::TableCell) => out.push_str(", "),
            Event::End(TagEnd::TableHead | TagEnd::TableRow) => out.truncate(out.trim_end_matches(", ").len()),
            Event::End(TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::CodeBlock | TagEnd::Item) => new_line(&mut out),
            _ => {}
        }
    }
    out.trim().to_string()
}

/// Most characters of a command or path quoted in [`describe`].
const DESCRIBE_CHARS: usize = 160;

/// What a permission request asks for, in one line, like "Claude wants to run: ls ~/Documents".
/// Only Claude Code asks through the permission tool.
pub fn describe(lang: &str, req: &PermissionRequest) -> String {
    worded(lang, "taskNotice.permission", req)
}

/// The stored failure reason when the person declined `req`, as one sentence:
/// "You declined: Claude wants to run: ls ~/Documents".
pub fn declined(lang: &str, req: &PermissionRequest) -> String {
    worded(lang, "taskNotice.declined", req)
}

/// `req` worded with the key under `prefix` that fits its tool and input.
fn worded(lang: &str, prefix: &str, req: &PermissionRequest) -> String {
    let field = |k: &str| {
        let v = req.input.get(k)?.as_str()?.split_whitespace().collect::<Vec<_>>().join(" ");
        (!v.is_empty()).then(|| clip(&v, DESCRIBE_CHARS))
    };
    let path = || field("file_path").or_else(|| field("notebook_path")).or_else(|| field("path"));
    let t = |name: &str, vars: &[(&str, &str)]| tr_in(lang, &format!("{prefix}.{name}"), vars);
    match req.tool.as_str() {
        "Bash" | "PowerShell" => match field("command") {
            Some(c) => t("run", &[("command", &c)]),
            None => t("runAny", &[]),
        },
        "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => match path() {
            Some(p) => t("change", &[("path", &p)]),
            None => t("changeAny", &[]),
        },
        "Read" | "Glob" | "Grep" | "LS" => match path() {
            Some(p) => t("read", &[("path", &p)]),
            None => t("readAny", &[]),
        },
        other => t("use", &[("tool", other)]),
    }
}

/// `text` as a whole sentence: a full stop added unless it already ends with one (`sentence`
/// in the UI's tasks.ts).
pub fn sentence(lang: &str, text: &str) -> String {
    if text.ends_with(['.', '!', '?', '\u{3002}', '\u{ff01}', '\u{ff1f}']) {
        text.to_string()
    } else {
        tr_in(lang, "task.needs.sentence", &[("text", text)])
    }
}

/// What the person has to do, on one line, as the Tasks screen says it (`needsLine` in the UI,
/// same keys).
pub fn needs_line(lang: &str, kind: &str, identity: &str, site: Option<&str>, note: Option<&str>) -> String {
    let named = site.map(str::trim).filter(|s| !s.is_empty());
    let t = |key: &str, vars: &[(&str, &str)]| tr_in(lang, key, vars);
    let both = |with_site: &str, without: &str, vars: &[(&str, &str)]| match named {
        Some(s) => {
            let mut all = vec![("site", s)];
            all.extend_from_slice(vars);
            t(with_site, &all)
        }
        None => t(without, vars),
    };
    match kind {
        "login" => both("task.needs.login", "task.needs.loginNoSite", &[("identity", identity)]),
        "captcha" => both("task.needs.captcha", "task.needs.captchaNoSite", &[("identity", identity)]),
        "payment" => both("task.needs.payment", "task.needs.paymentNoSite", &[]),
        "posting" => both("task.needs.posting", "task.needs.postingNoSite", &[]),
        "signin" => t("task.needs.signin", &[]),
        "permission" => {
            let what = match note.map(str::trim).filter(|n| !n.is_empty()) {
                Some(n) => n.to_string(),
                None => t("task.needs.permissionDefault", &[]),
            };
            t("task.needs.permission", &[("what", &sentence(lang, &what))])
        }
        _ => {
            let note = note.map(|n| n.split_whitespace().collect::<Vec<_>>().join(" ")).filter(|n| !n.is_empty());
            match note {
                Some(n) => {
                    let n = sentence(lang, &n);
                    both("task.needs.manualOnNote", "task.needs.manualNote", &[("identity", identity), ("note", &n)])
                }
                None => both("task.needs.manualOn", "task.needs.manual", &[("identity", identity)]),
            }
        }
    }
}

/// Title and body of the notification for a finished run. None for `Running`, and for
/// `Stopped` (the person did that). `at` is the local time a missed run was due, like "9:00 AM".
pub fn notice_for(lang: &str, task_name: &str, outcome: &RunOutcome, summary: Option<&str>, at: Option<&str>) -> Option<(String, String)> {
    let t = |key: &str, vars: &[(&str, &str)]| tr_in(lang, key, vars);
    let task = [("task", task_name)];
    match outcome {
        RunOutcome::Running | RunOutcome::Stopped => None,
        RunOutcome::Done => {
            let body = match summary.map(plain).filter(|s| !s.is_empty()) {
                Some(s) => clip(&s, BODY_CHARS),
                None => t("taskNotice.done.body", &[]),
            };
            Some((t("taskNotice.done.title", &task), body))
        }
        RunOutcome::NeedsYou { kind, identity, site, note, .. } => {
            let line = needs_line(lang, kind, identity, site.as_deref(), note.as_deref());
            Some((t("taskNotice.needs.title", &task), t("taskNotice.needs.body", &[("line", &line)])))
        }
        RunOutcome::Failed { reason } => Some((t("taskNotice.failed.title", &task), reason.clone())),
        RunOutcome::Missed => Some((
            t("taskNotice.missed.title", &task),
            match at {
                Some(at) => t("taskNotice.missed.body", &[("time", at)]),
                None => t("taskNotice.missed.bodyNoTime", &[]),
            },
        )),
    }
}

/// The notification for a finished record of `task`, or None when the person does not want it.
pub fn notice_for_record(lang: &str, task: &Task, record: &RunRecord) -> Option<(String, String)> {
    if record.outcome == RunOutcome::Done && !task.notify_done {
        return None;
    }
    let format = tr_in(lang, "time.short_format", &[]);
    let at = Local.timestamp_millis_opt(record.started_at).single().map(|t| t.format(&format).to_string());
    notice_for(lang, &task.name, &record.outcome, record.summary.as_deref(), at.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::ChatScope;
    use crate::schedule::Schedule;
    use crate::tasks::RunTrigger;
    use burrowser_agents::AgentId;

    fn task(notify_done: bool) -> Task {
        Task {
            id: "t".into(),
            name: "Inbox".into(),
            prompt: "p".into(),
            agent: AgentId::Claude,
            scope: ChatScope::All,
            schedule: Schedule::Manual,
            enabled: true,
            notify_done,
            created_at: 0,
            last_due: None,
            project_id: "p".into(),
        }
    }

    fn req(tool: &str, input: serde_json::Value) -> PermissionRequest {
        PermissionRequest { id: "t".into(), tool: tool.into(), input }
    }

    #[test]
    fn a_permission_request_in_words() {
        use serde_json::json;
        assert_eq!(describe("en", &req("Bash", json!({ "command": "ls  ~/Documents\n| wc -l" }))), "Claude wants to run: ls ~/Documents | wc -l");
        assert_eq!(describe("en", &req("Edit", json!({ "file_path": "/Users/me/a.md" }))), "Claude wants to change /Users/me/a.md");
        assert_eq!(describe("en", &req("NotebookEdit", json!({ "notebook_path": "/n.ipynb" }))), "Claude wants to change /n.ipynb");
        assert_eq!(describe("en", &req("Read", json!({ "file_path": "/etc/hosts" }))), "Claude wants to read /etc/hosts");
        assert_eq!(describe("en", &req("Grep", json!({ "pattern": "x" }))), "Claude wants to read files");
        assert_eq!(describe("en", &req("Bash", json!({}))), "Claude wants to run a command");
        assert_eq!(describe("en", &req("PowerShell", json!({ "command": "Get-ChildItem" }))), "Claude wants to run: Get-ChildItem");
        assert_eq!(describe("en", &req("mcp__x__y", json!({}))), "Claude wants to use mcp__x__y");
        let long = "a".repeat(400);
        assert_eq!(describe("en", &req("Bash", json!({ "command": long }))).chars().count(), "Claude wants to run: ".len() + DESCRIBE_CHARS + 1);
        let o = RunOutcome::NeedsYou {
            kind: "permission".into(),
            identity: String::new(),
            site: None,
            note: Some("Claude wants to run: ls".into()),
            permission: Some(req("Bash", json!({ "command": "ls" }))),
        };
        assert_eq!(
            notice_for("en", "Inbox", &o, None, None),
            Some(("Inbox needs you".into(), "Claude wants to run: ls. Allow or decline it. The task is paused until you do.".into()))
        );
    }

    #[test]
    fn a_declined_request_is_one_sentence() {
        use serde_json::json;
        assert_eq!(declined("en", &req("Bash", json!({ "command": "ls ~/Documents" }))), "You declined: Claude wants to run: ls ~/Documents");
        assert_eq!(declined("en", &req("Write", json!({}))), "You declined: Claude wants to change a file");
        assert_eq!(declined("en", &req("WebFetch", json!({}))), "You declined: Claude wants to use WebFetch");
        assert_eq!(declined("de", &req("Read", json!({}))), tr_in("de", "taskNotice.declined.readAny", &[]));
    }

    fn record(outcome: RunOutcome, started_at: i64) -> RunRecord {
        RunRecord {
            id: "r".into(),
            task_id: "t".into(),
            trigger: RunTrigger::Scheduled,
            started_at,
            ended_at: None,
            outcome,
            summary: None,
            agent_session: None,
            cost_usd: None,
            agent: None,
            downloads: Vec::new(),
        }
    }

    #[test]
    fn done_with_and_without_summary() {
        assert_eq!(
            notice_for("en", "Inbox", &RunOutcome::Done, Some("Three new mails."), None),
            Some(("Inbox: done".into(), "Three new mails.".into()))
        );
        assert_eq!(
            notice_for("en", "Inbox", &RunOutcome::Done, None, None),
            Some(("Inbox: done".into(), "Finished. Open Burrowser to see what it did.".into()))
        );
    }

    #[test]
    fn done_summary_is_shown_without_markdown() {
        let body = |s: &str| notice_for("en", "T", &RunOutcome::Done, Some(s), None).unwrap().1;
        assert_eq!(body("## Orders\n\n**Desk** shipped, see [the order](https://shop.example/1) and `notes.txt`."), "Orders\nDesk shipped, see the order and notes.txt.");
        assert_eq!(body("- [x] one\n- two\n  - three\n\n1. first"), "- one\n- two\n- three\n- first");
        assert_eq!(body("| Order | Status |\n|---|---|\n| Desk | ~~late~~ Shipped |"), "Order, Status\nDesk, late Shipped");
        assert_eq!(body("```sh\nls\n```\n> done<br>now"), "ls\ndonenow");
        assert_eq!(body("5 * 3 < 20 & snake_case_name\nnext"), "5 * 3 < 20 & snake_case_name\nnext");
        // nothing readable left: the standard line instead of an empty notification
        assert_eq!(body("---"), "Finished. Open Burrowser to see what it did.");
    }

    #[test]
    fn done_summary_is_cut_at_180_chars() {
        let long = "é".repeat(200);
        let (_, body) = notice_for("en", "T", &RunOutcome::Done, Some(&long), None).unwrap();
        assert_eq!(body, format!("{}…", "é".repeat(180)));
        let exact = "a".repeat(180);
        assert_eq!(notice_for("en", "T", &RunOutcome::Done, Some(&exact), None).unwrap().1, exact);
    }

    #[test]
    fn needs_you_per_kind() {
        let n = |kind: &str, site: Option<&str>| {
            let o = RunOutcome::NeedsYou { kind: kind.into(), identity: "Work".into(), site: site.map(Into::into), note: None, permission: None };
            notice_for("en", "Inbox", &o, None, None).unwrap()
        };
        assert_eq!(
            n("login", Some("mail.example")),
            ("Inbox needs you".into(), "Sign in to mail.example in Work, then continue. The task is paused until you do.".into())
        );
        assert_eq!(n("captcha", Some("a.example")).1, "Check a.example in Work, then continue. The task is paused until you do.");
        assert_eq!(n("payment", Some("a.example")).1, "Confirm the payment on a.example yourself. The task is paused until you do.");
        assert_eq!(n("posting", None).1, "Post on the site yourself. The task is paused until you do.");
        assert_eq!(n("signin", None).1, "Sign in to Burrowser, then continue. The task is paused until you do.");
    }

    #[test]
    fn manual_handoff_says_what_the_agent_asked() {
        let n = |site: Option<&str>, note: Option<&str>| needs_line("en", "manual", "Shop", site, note);
        assert_eq!(n(Some("store.example"), Some("Pick a delivery slot")), "Shop needs you on store.example: Pick a delivery slot.");
        assert_eq!(n(Some("store.example"), Some("Is this the right size?")), "Shop needs you on store.example: Is this the right size?");
        assert_eq!(n(None, Some("Approve the\nnew address.")), "Shop needs you: Approve the new address.");
        assert_eq!(n(Some("store.example"), None), "Shop needs you on store.example.");
        assert_eq!(n(None, Some("  ")), "Shop needs you.");
        let o = RunOutcome::NeedsYou { kind: "manual".into(), identity: "Shop".into(), site: None, note: Some("Pick a size".into()), permission: None };
        assert_eq!(notice_for("en", "Inbox", &o, None, None).unwrap().1, "Shop needs you: Pick a size. The task is paused until you do.");
    }

    #[test]
    fn failed_and_missed() {
        assert_eq!(
            notice_for("en", "Inbox", &RunOutcome::Failed { reason: "No browser".into() }, None, None),
            Some(("Inbox didn't finish".into(), "No browser".into()))
        );
        assert_eq!(
            notice_for("en", "Inbox", &RunOutcome::Missed, None, Some("9:00 AM")),
            Some(("Inbox was missed".into(), "The computer was asleep or Burrowser wasn't running at 9:00 AM.".into()))
        );
    }

    #[test]
    fn running_and_stopped_are_silent() {
        assert_eq!(notice_for("en", "T", &RunOutcome::Running, None, None), None);
        assert_eq!(notice_for("en", "T", &RunOutcome::Stopped, None, None), None);
    }

    #[test]
    fn notify_done_off_silences_done_only() {
        assert_eq!(notice_for_record("en", &task(false), &record(RunOutcome::Done, 0)), None);
        assert!(notice_for_record("en", &task(true), &record(RunOutcome::Done, 0)).is_some());
        assert!(notice_for_record("en", &task(false), &record(RunOutcome::Failed { reason: "x".into() }, 0)).is_some());
    }

    #[test]
    fn missed_time_is_local_12_hour() {
        let ms = Local.with_ymd_and_hms(2026, 12, 5, 9, 0, 0).unwrap().timestamp_millis();
        let (_, body) = notice_for_record("en", &task(true), &record(RunOutcome::Missed, ms)).unwrap();
        assert_eq!(body, "The computer was asleep or Burrowser wasn't running at 9:00 AM.");
    }
}
