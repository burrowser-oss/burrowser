//! The tray icon is Burrowser's home: status, the Browsers submenu (Show / Tuck away), show the
//! window, Done during a handoff (fallback when the toast is gone), copy the MCP config, quit.

use crate::i18n::{lang, tr, tr_in, tr_n_in};
use crate::shell::{AppSnapshot, Shell};
use crate::state::BrowserView;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use tauri::image::Image;
use tauri::menu::{IsMenuItem, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::{TrayIcon, TrayIconBuilder};
use tauri::{AppHandle, Emitter, Manager, Wry};

pub struct TrayHandles {
    pub icon: TrayIcon<Wry>,
    pub status: MenuItem<Wry>,
    pub menu: Menu<Wry>,
    /// "{n} tasks need you", first in the menu only while some do.
    pub tasks: MenuItem<Wry>,
    tasks_shown: AtomicBool,
    /// "Getting the browser engine ready: 42%", first in the menu only while an engine downloads.
    pub engine: MenuItem<Wry>,
    engine_shown: AtomicBool,
    /// "Restart to update", just above Quit only while a downloaded update waits.
    pub update: MenuItem<Wry>,
    update_shown: AtomicBool,
    pub sessions: Submenu<Wry>,
    pub done: MenuItem<Wry>,
    show: MenuItem<Wry>,
    copy: MenuItem<Wry>,
    quit: MenuItem<Wry>,
    /// What the sessions submenu shows now, to rebuild it only on change; None rebuilds it.
    shown: Mutex<Option<Vec<SessionEntry>>>,
}

/// One running browser in the tray.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionEntry {
    pub session_id: String,
    pub label: String,
    pub shown: bool,
}

/// "Work: mail.example" (or the title when the page has no host).
pub fn session_entries(lang: &str, browsers: &[BrowserView]) -> Vec<SessionEntry> {
    browsers
        .iter()
        .map(|b| {
            let place = b.host.clone().or_else(|| b.title.clone());
            let needs = b.status == crate::state::BrowserStatus::Needs;
            let identity = b.identity_name.as_str();
            SessionEntry {
                session_id: b.session_id.clone(),
                label: match (place, needs) {
                    (Some(p), false) => tr_in(lang, "tray.session.place", &[("identity", identity), ("place", &p)]),
                    (Some(p), true) => tr_in(lang, "tray.session.placeNeeds", &[("identity", identity), ("place", &p)]),
                    (None, true) => tr_in(lang, "tray.session.needs", &[("identity", identity)]),
                    (None, false) => identity.to_string(),
                },
                shown: b.shown,
            }
        })
        .collect()
}

/// Menu ids for a session's actions: "show:<id>" and "tuck:<id>".
pub fn parse_action(id: &str) -> Option<(&str, &str)> {
    let (verb, sid) = id.split_once(':')?;
    matches!(verb, "show" | "tuck").then_some((verb, sid))
}

/// The first menu item while tasks wait for the person; None when none do.
pub fn needs_you_label(lang: &str, n: usize) -> Option<String> {
    (n > 0).then(|| tr_n_in(lang, "tray.tasksNeedYou", n as i64, &[]))
}

/// The first line during a handoff: its title, and the profile when known.
pub fn tray_handoff_line(lang: &str, title: &str, identity: &str) -> String {
    if identity.is_empty() {
        tr_in(lang, "tray.status.handoffNoIdentity", &[("title", title)])
    } else {
        tr_in(lang, "tray.status.handoff", &[("title", title), ("identity", identity)])
    }
}

/// The status line with the running tasks appended.
pub fn tooltip(lang: &str, status: &str, running_tasks: usize) -> String {
    match running_tasks {
        0 => status.to_string(),
        n => tr_n_in(lang, "tray.tooltip.running", n as i64, &[("status", status)]),
    }
}

/// How many tasks wait for the person and how many run, by each task's latest record.
fn task_counts(store: &crate::tasks::TaskStore) -> (usize, usize) {
    use crate::tasks::RunOutcome;
    let (mut needs, mut running) = (0, 0);
    for t in store.list() {
        match store.last_run(&t.id).map(|r| r.outcome) {
            Some(RunOutcome::NeedsYou { .. }) => needs += 1,
            Some(RunOutcome::Running) => running += 1,
            _ => {}
        }
    }
    (needs, running)
}

/// Sent to the UI when the tray asks for a screen: `{ section }`.
pub const EV_NAVIGATE: &str = "bw://navigate";

#[cfg(target_os = "macos")]
const IDLE_ICON: &[u8] = include_bytes!("../icons/tray/trayTemplate@2x.png");
#[cfg(target_os = "macos")]
const ATTENTION_ICON: &[u8] = include_bytes!("../icons/tray/trayAttentionTemplate@2x.png");
#[cfg(not(target_os = "macos"))]
const COLOR_ICON: &[u8] = include_bytes!("../icons/32x32.png");

fn icon(attention: bool) -> Image<'static> {
    #[cfg(not(target_os = "macos"))]
    {
        let _ = attention;
        Image::from_bytes(COLOR_ICON).expect("bundled tray icon")
    }
    #[cfg(target_os = "macos")]
    Image::from_bytes(if attention { ATTENTION_ICON } else { IDLE_ICON }).expect("bundled tray icon")
}

pub fn create(app: &AppHandle) -> tauri::Result<()> {
    let l = lang();
    let quiet = tr_in(l, "tray.status.quiet", &[]);
    let status = MenuItem::with_id(app, "status", &quiet, false, None::<&str>)?;
    // the tasks and engine lines get their text when they are shown
    let tasks = MenuItem::with_id(app, "tasks", tr_n_in(l, "tray.tasksNeedYou", 2, &[]), true, None::<&str>)?;
    let engine = MenuItem::with_id(app, "engine", tr_in(l, "tray.engine.first", &[]), false, None::<&str>)?;
    let update = MenuItem::with_id(app, "update", tr_in(l, "tray.restartToUpdate", &[]), true, None::<&str>)?;
    let sessions = Submenu::with_id(app, "sessions", tr_in(l, "tray.browsers", &[("n", "0")]), false)?;
    let show = MenuItem::with_id(app, "show", tr_in(l, "tray.showWindow", &[]), true, None::<&str>)?;
    let done = MenuItem::with_id(app, "done", tr_in(l, "tray.done", &[]), false, None::<&str>)?;
    let copy = MenuItem::with_id(app, "copy", tr_in(l, "tray.copyMcp", &[]), true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", tr_in(l, "tray.quit", &[]), true, Some("CmdOrCtrl+Q"))?;
    let menu = Menu::with_items(
        app,
        &[
            &status,
            &sessions,
            &PredefinedMenuItem::separator(app)?,
            &show,
            &done,
            &copy,
            &PredefinedMenuItem::separator(app)?,
            &quit,
        ],
    )?;
    let tray = TrayIconBuilder::with_id("burrowser")
        .icon_templated(icon(false))
        .tooltip(&quiet)
        .menu(&menu)
        .show_menu_on_left_click(true)
        .on_menu_event(|app, event| {
            let Some(shell) = app.try_state::<Arc<Shell>>() else { return };
            match event.id().as_ref() {
                "status" => crate::toast::show(app, &shell),
                "show" => crate::show_main(app),
                "tasks" => {
                    crate::show_main(app);
                    let _ = app.emit(EV_NAVIGATE, serde_json::json!({ "section": "tasks" }));
                }
                "done" => {
                    shell.core.handoff_done();
                    shell.broadcast();
                }
                "copy" => {
                    use tauri_plugin_clipboard_manager::ClipboardExt;
                    let _ = app.clipboard().write_text(shell.mcp_config());
                }
                "quit" => crate::quit(app),
                "update" => crate::app_update::tray_restart(app),
                other => {
                    let Some((verb, sid)) = parse_action(other) else { return };
                    let (shell, sid, show) = (shell.inner().clone(), sid.to_string(), verb == "show");
                    tauri::async_runtime::spawn(async move {
                        let r = if show { shell.show_browser(&sid).await } else { shell.core.tuck_away(&sid).await.map_err(Into::into) };
                        if let Err(e) = r {
                            log::warn!("tray {}: {}", if show { "show" } else { "tuck away" }, e.message);
                            let title = tr(if show { "tray.showFailed" } else { "tray.tuckFailed" }, &[]);
                            shell.notice_error(&title, &e.message);
                        }
                        shell.broadcast();
                    });
                }
            }
        })
        .build(app)?;
    app.manage(TrayHandles {
        icon: tray,
        menu,
        status,
        tasks,
        tasks_shown: AtomicBool::new(false),
        engine,
        engine_shown: AtomicBool::new(false),
        update,
        update_shown: AtomicBool::new(false),
        sessions,
        done,
        show,
        copy,
        quit,
        shown: Mutex::new(Some(vec![])),
    });
    log::info!("tray ready");
    Ok(())
}

/// Shows `label` as the menu's first line while an engine downloads; None removes it.
pub fn set_engine_line(app: &AppHandle, label: Option<String>) {
    let Some(t) = app.try_state::<TrayHandles>() else { return };
    // Same claim-the-flag-first pattern as the tasks line: no lock across a menu call.
    match label {
        Some(label) => {
            let _ = t.engine.set_text(label);
            if !t.engine_shown.swap(true, Ordering::AcqRel) && t.menu.insert(&t.engine, 0).is_err() {
                t.engine_shown.store(false, Ordering::Release);
            }
        }
        None => {
            if t.engine_shown.swap(false, Ordering::AcqRel) && t.menu.remove(&t.engine).is_err() {
                t.engine_shown.store(true, Ordering::Release);
            }
        }
    }
}

/// Shows "Restart to update" just above Quit while a downloaded update waits; hides it otherwise.
pub fn set_update_item(app: &AppHandle, ready: bool) {
    let Some(t) = app.try_state::<TrayHandles>() else { return };
    if ready {
        if !t.update_shown.swap(true, Ordering::AcqRel) {
            let above_quit = t.menu.items().map(|i| i.len().saturating_sub(1)).unwrap_or(0);
            if t.menu.insert(&t.update, above_quit).is_err() {
                t.update_shown.store(false, Ordering::Release);
            }
        }
    } else if t.update_shown.swap(false, Ordering::AcqRel) && t.menu.remove(&t.update).is_err() {
        t.update_shown.store(true, Ordering::Release);
    }
}

/// The language changed: the fixed words of the menu in `lang`. The words that follow the state
/// come with the next `refresh`; the browsers submenu is rebuilt then too.
pub fn relabel(app: &AppHandle, lang: &str) {
    let Some(t) = app.try_state::<TrayHandles>() else { return };
    let _ = t.update.set_text(tr_in(lang, "tray.restartToUpdate", &[]));
    let _ = t.show.set_text(tr_in(lang, "tray.showWindow", &[]));
    let _ = t.done.set_text(tr_in(lang, "tray.done", &[]));
    let _ = t.copy.set_text(tr_in(lang, "tray.copyMcp", &[]));
    let _ = t.quit.set_text(tr_in(lang, "tray.quit", &[]));
    // the submenu's Show and Tuck away items are only remade when the entries differ
    *t.shown.lock().unwrap() = None;
}

/// Brings the menu and icon in line with the state.
pub fn refresh(app: &AppHandle, snap: &AppSnapshot, browsers: &[BrowserView]) {
    let Some(t) = app.try_state::<TrayHandles>() else { return };
    let l = lang();
    let (tasks_need, tasks_running) = match app.try_state::<Arc<Shell>>() {
        Some(shell) => task_counts(&shell.tasks),
        None => (0, 0),
    };
    let needs = snap.handoff.is_some();
    let status = match &snap.handoff {
        Some(h) => tray_handoff_line(l, &h.title, &h.identity),
        None => snap.tray_status.clone(),
    };
    let _ = t.status.set_text(status);
    // While someone is needed, the first item reopens the handoff card.
    let _ = t.status.set_enabled(needs);
    // No lock is held across a menu call: those hop to the main thread, which may be waiting
    // on us. The flag is claimed first, so two threads never insert the item twice.
    match needs_you_label(l, tasks_need) {
        Some(label) => {
            let _ = t.tasks.set_text(label);
            if !t.tasks_shown.swap(true, Ordering::AcqRel) && t.menu.insert(&t.tasks, 0).is_err() {
                t.tasks_shown.store(false, Ordering::Release);
            }
        }
        None => {
            if t.tasks_shown.swap(false, Ordering::AcqRel) && t.menu.remove(&t.tasks).is_err() {
                t.tasks_shown.store(true, Ordering::Release);
            }
        }
    }
    set_engine_line(app, crate::kernel_ui::tray_line(l, snap.kernel_download.as_ref()));
    let _ = t.sessions.set_text(tr_in(l, "tray.browsers", &[("n", &browsers.len().to_string())]));
    let _ = t.sessions.set_enabled(!browsers.is_empty());
    let entries = session_entries(l, browsers);
    let changed = {
        let mut shown = t.shown.lock().unwrap();
        let changed = shown.as_ref() != Some(&entries);
        if changed {
            *shown = Some(entries.clone());
        }
        changed
    };
    if changed {
        if let Err(e) = rebuild_sessions(app, l, &t.sessions, &entries) {
            log::warn!("tray sessions: {e}");
        }
    }
    // Done hands a browser back; a sign-in wait has nothing to hand back
    let _ = t.done.set_enabled(snap.handoff.as_ref().is_some_and(|h| h.kind != crate::core_api::HandoffKind::SignIn));
    let _ = t.icon.set_tooltip(Some(&tooltip(l, &snap.tray_status, tasks_running)));
    // template on macOS (the system tints it); a plain color icon elsewhere
    let _ = t.icon.set_icon_templated(Some(icon(needs || snap.approvals > 0 || tasks_need > 0)));
}

fn rebuild_sessions(app: &AppHandle, lang: &str, menu: &Submenu<Wry>, entries: &[SessionEntry]) -> tauri::Result<()> {
    for item in menu.items()? {
        menu.remove(&item as &dyn IsMenuItem<Wry>)?;
    }
    for e in entries {
        let show = MenuItem::with_id(app, format!("show:{}", e.session_id), tr_in(lang, "tray.session.show", &[]), !e.shown, None::<&str>)?;
        let tuck = MenuItem::with_id(app, format!("tuck:{}", e.session_id), tr_in(lang, "tray.session.tuckAway", &[]), e.shown, None::<&str>)?;
        let sub = Submenu::with_items(app, &e.label, true, &[&show, &tuck])?;
        menu.append(&sub)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core_api::OpenedBy;
    use crate::state::BrowserStatus;

    fn view(name: &str, host: Option<&str>, status: BrowserStatus) -> BrowserView {
        BrowserView {
            session_id: format!("s-{name}"),
            identity_id: name.into(),
            identity_name: name.into(),
            tone: 0,
            url: None,
            title: Some("Blank".into()),
            host: host.map(Into::into),
            shown: status == BrowserStatus::Open,
            opened_by: OpenedBy::Person,
            agent: None,
            status,
            started_at: 0,
            run_ids: vec![],
        }
    }

    #[test]
    fn needs_you_label_plural() {
        assert_eq!(needs_you_label("en", 0), None);
        assert_eq!(needs_you_label("en", 1).as_deref(), Some("1 task needs you"));
        assert_eq!(needs_you_label("en", 3).as_deref(), Some("3 tasks need you"));
    }

    #[test]
    fn handoff_line_names_the_profile_only_when_known() {
        assert_eq!(tray_handoff_line("en", "Sign in to x.com", "Work"), "Sign in to x.com (Work)");
        assert_eq!(tray_handoff_line("en", "Sign in to x.com", ""), "Sign in to x.com");
    }

    #[test]
    fn tooltip_appends_running_tasks() {
        assert_eq!(tooltip("en", "Burrowser: all quiet", 0), "Burrowser: all quiet");
        assert_eq!(tooltip("en", "Burrowser: all quiet", 1), "Burrowser: all quiet, 1 task running");
        assert_eq!(tooltip("en", "Burrowser needs you", 2), "Burrowser needs you, 2 tasks running");
    }

    #[test]
    fn session_labels_and_actions() {
        let e = session_entries("en", &[view("Work", Some("mail.example"), BrowserStatus::Needs), view("Home", None, BrowserStatus::Open)]);
        assert_eq!(e[0].label, "Work: mail.example (needs you)");
        assert_eq!(e[1].label, "Home: Blank");
        assert!(e[1].shown);
        assert_eq!(parse_action("tuck:s-1"), Some(("tuck", "s-1")));
        assert_eq!(parse_action("quit"), None);
        assert_eq!(parse_action("open:s-1"), None);
    }
}
