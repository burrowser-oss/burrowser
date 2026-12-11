//! The handoff toast: a small frameless always-on-top window in the screen corner. It does not
//! take focus when it appears; "Open the window" shows the browser window, "Later" hides it.
//! Desktop notifications are not used for this: their click reporting is not dependable
//! (macOS dev builds post as Terminal, Windows drops clicks once a toast is in Action Center).

use crate::shell::Shell;
use tauri::{AppHandle, Manager, PhysicalPosition, WebviewUrl, WebviewWindowBuilder};

pub const LABEL: &str = "toast";
const W: f64 = 408.0;
const H: f64 = 236.0;
const MARGIN: f64 = 12.0;

fn place(app: &AppHandle, win: &tauri::WebviewWindow) {
    let Ok(Some(mon)) = app.primary_monitor() else { return };
    let scale = mon.scale_factor();
    let area = mon.work_area();
    let x = area.position.x as f64 + area.size.width as f64 - (W + MARGIN) * scale;
    // macOS notifications live top right, Windows and Linux bottom right
    let y = if cfg!(target_os = "macos") {
        area.position.y as f64 + MARGIN * scale
    } else {
        area.position.y as f64 + area.size.height as f64 - (H + MARGIN) * scale
    };
    let _ = win.set_position(PhysicalPosition::new(x.round() as i32, y.round() as i32));
}

/// Shows the toast for the active handoff, or the sign-in an agent waits for (no-op when
/// nobody is needed).
pub fn show(app: &AppHandle, shell: &Shell) {
    if shell.current_handoff().is_none() {
        return;
    }
    if let Some(w) = app.get_webview_window(LABEL) {
        place(app, &w);
        let _ = w.show();
        shell.broadcast();
        return;
    }
    let built = WebviewWindowBuilder::new(app, LABEL, WebviewUrl::App("toast.html".into()))
        .title(crate::i18n::tr("handoffCard.windowTitle", &[]))
        .inner_size(W, H)
        .resizable(false)
        .decorations(false)
        .transparent(true)
        .shadow(false)
        .always_on_top(true)
        .visible_on_all_workspaces(true)
        .skip_taskbar(true)
        .focused(false)
        .accept_first_mouse(true)
        .visible(false)
        .build();
    match built {
        Ok(w) => {
            place(app, &w);
            let _ = w.show();
        }
        Err(e) => {
            log::warn!("toast window failed ({e}); falling back to a system notification");
            notify_fallback(app, shell);
        }
    }
}

/// The language changed: the toast window's title in `lang`.
pub fn relabel(app: &AppHandle, lang: &str) {
    if let Some(w) = app.get_webview_window(LABEL) {
        let _ = w.set_title(&crate::i18n::tr_in(lang, "handoffCard.windowTitle", &[]));
    }
}

pub fn hide(app: &AppHandle) {
    if let Some(w) = app.get_webview_window(LABEL) {
        let _ = w.hide();
    }
}

fn notify_fallback(app: &AppHandle, shell: &Shell) {
    use tauri_plugin_notification::NotificationExt;
    if let Some(v) = shell.current_handoff() {
        let _ = app.notification().builder().title(v.notify_title).body(v.notify_body).show();
    }
}
