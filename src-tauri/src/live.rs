//! Live views for the chat's browser panel: frames from the core go to the UI over a Tauri
//! channel. The UI starts a view only while the panel and the app window are visible and stops
//! it when either is hidden or the run has been over for a while; the shell also stops every
//! view when the main window is hidden.

use crate::core_api::{LiveFrames, LiveSource};
use serde::Serialize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use tauri::async_runtime::JoinHandle;

/// What the UI receives on a live-view channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum LiveMessage {
    /// `src` is a JPEG data URL.
    Frame { src: String, source: LiveSource },
    /// The view ended by itself (the browser closed).
    Ended,
    /// The shell stopped the view (the window was hidden, or another view took its place); the
    /// UI starts a new one when it is shown again.
    Stopped,
}

/// Views that may run at once; starting another stops the oldest (a panel that remounted).
pub const MAX_VIEWS: usize = 2;

/// Hands frames to `send` until the view ends or `send` reports that nobody listens.
pub async fn pump(mut frames: Box<dyn LiveFrames>, mut send: impl FnMut(LiveMessage) -> bool) {
    while let Some(f) = frames.next().await {
        if !send(LiveMessage::Frame { src: format!("data:image/jpeg;base64,{}", f.jpeg_base64), source: f.source }) {
            return;
        }
    }
    let _ = send(LiveMessage::Ended);
}

/// Tells a view's UI something without the view's task (used when the shell stops it).
pub type Notify = Box<dyn Fn(LiveMessage) + Send + Sync>;

struct View {
    id: String,
    task: JoinHandle<()>,
    notify: Notify,
}

impl View {
    /// Stopped by the shell: the UI hears about it.
    fn stop_and_tell(self) {
        self.task.abort();
        (self.notify)(LiveMessage::Stopped);
    }
}

/// The running views, by id, oldest first, and whether the main window is visible.
pub struct LiveViews {
    views: Mutex<Vec<View>>,
    visible: AtomicBool,
}

impl Default for LiveViews {
    fn default() -> Self {
        LiveViews { views: Mutex::new(Vec::new()), visible: AtomicBool::new(true) }
    }
}

impl LiveViews {
    /// Keeps a started view; stops the oldest ones beyond `MAX_VIEWS`. A view that starts while
    /// the window is hidden (a start that raced the hide) is stopped at once.
    pub fn add(&self, id: String, task: JoinHandle<()>, notify: Notify) {
        let view = View { id, task, notify };
        if !self.visible.load(Ordering::SeqCst) {
            view.stop_and_tell();
            return;
        }
        let evicted: Vec<View> = {
            let mut g = self.views.lock().unwrap();
            g.push(view);
            let extra = g.len().saturating_sub(MAX_VIEWS);
            g.drain(..extra).collect()
        };
        evicted.into_iter().for_each(View::stop_and_tell);
    }

    /// Stops a view the UI no longer wants (dropping its frames stops the screencast). False if
    /// it was not running.
    pub fn stop(&self, id: &str) -> bool {
        let mut g = self.views.lock().unwrap();
        let Some(i) = g.iter().position(|v| v.id == id) else { return false };
        g.remove(i).task.abort();
        true
    }

    /// A view that ended by itself.
    pub fn forget(&self, id: &str) {
        self.views.lock().unwrap().retain(|v| v.id != id);
    }

    /// Stops every view, e.g. views left over from a page that reloaded.
    pub fn stop_all(&self) {
        let all: Vec<View> = self.views.lock().unwrap().drain(..).collect();
        all.into_iter().for_each(View::stop_and_tell);
    }

    /// The main window was hidden (every view stops, none starts) or shown again.
    pub fn set_visible(&self, visible: bool) {
        self.visible.store(visible, Ordering::SeqCst);
        if !visible {
            self.stop_all();
        }
    }

    pub fn running(&self) -> Vec<String> {
        self.views.lock().unwrap().iter().map(|v| v.id.clone()).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core_api::LiveFrame;
    use async_trait::async_trait;
    use std::collections::VecDeque;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    struct Script(VecDeque<LiveFrame>, Arc<AtomicBool>);

    #[async_trait]
    impl LiveFrames for Script {
        async fn next(&mut self) -> Option<LiveFrame> {
            self.0.pop_front()
        }
    }

    impl Drop for Script {
        fn drop(&mut self) {
            self.1.store(true, Ordering::SeqCst);
        }
    }

    fn frames(n: usize) -> (Box<dyn LiveFrames>, Arc<AtomicBool>) {
        let dropped = Arc::new(AtomicBool::new(false));
        let q = (0..n).map(|i| LiveFrame { jpeg_base64: format!("f{i}"), source: if i == 0 { LiveSource::Screencast } else { LiveSource::Capture } }).collect();
        (Box::new(Script(q, dropped.clone())), dropped)
    }

    #[tokio::test]
    async fn frames_become_data_urls_then_ended() {
        let (f, dropped) = frames(2);
        let mut got = vec![];
        pump(f, |m| {
            got.push(m);
            true
        })
        .await;
        assert_eq!(
            got,
            vec![
                LiveMessage::Frame { src: "data:image/jpeg;base64,f0".into(), source: LiveSource::Screencast },
                LiveMessage::Frame { src: "data:image/jpeg;base64,f1".into(), source: LiveSource::Capture },
                LiveMessage::Ended,
            ]
        );
        assert!(dropped.load(Ordering::SeqCst));
    }

    #[tokio::test]
    async fn a_listener_that_went_away_stops_the_view() {
        let (f, dropped) = frames(5);
        let mut n = 0;
        pump(f, |_| {
            n += 1;
            false
        })
        .await;
        assert_eq!(n, 1);
        assert!(dropped.load(Ordering::SeqCst), "the core view is dropped, which stops the screencast");
    }

    #[test]
    fn message_json_is_what_the_ui_reads() {
        let m = LiveMessage::Frame { src: "data:x".into(), source: LiveSource::Capture };
        assert_eq!(serde_json::to_value(&m).unwrap(), serde_json::json!({ "type": "frame", "src": "data:x", "source": "capture" }));
        assert_eq!(serde_json::to_value(LiveMessage::Ended).unwrap(), serde_json::json!({ "type": "ended" }));
        assert_eq!(serde_json::to_value(LiveMessage::Stopped).unwrap(), serde_json::json!({ "type": "stopped" }));
    }

    type Told = Arc<std::sync::Mutex<Vec<(String, LiveMessage)>>>;

    fn teller(told: &Told, id: &str) -> Notify {
        let (told, id) = (told.clone(), id.to_string());
        Box::new(move |m| told.lock().unwrap().push((id.clone(), m)))
    }

    #[tokio::test]
    async fn views_stop_by_id_all_at_once_and_beyond_the_limit() {
        let views = LiveViews::default();
        let told: Told = Default::default();
        let pending = || tauri::async_runtime::spawn(std::future::pending::<()>());
        views.add("a".into(), pending(), teller(&told, "a"));
        views.add("b".into(), pending(), teller(&told, "b"));
        views.add("c".into(), pending(), teller(&told, "c"));
        assert_eq!(views.running(), vec!["b".to_string(), "c".to_string()], "the oldest one is stopped");
        assert_eq!(*told.lock().unwrap(), vec![("a".to_string(), LiveMessage::Stopped)], "and its panel is told");
        // a stop the UI asked for needs no message
        assert!(views.stop("b"));
        assert!(!views.stop("b"));
        views.forget("c");
        assert!(views.running().is_empty());
        views.add("d".into(), pending(), teller(&told, "d"));
        views.stop_all();
        assert!(views.running().is_empty());
        assert_eq!(told.lock().unwrap().last(), Some(&("d".to_string(), LiveMessage::Stopped)));
        assert_eq!(told.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn a_hidden_window_stops_every_view_and_refuses_new_ones_until_shown() {
        let views = LiveViews::default();
        let told: Told = Default::default();
        let pending = || tauri::async_runtime::spawn(std::future::pending::<()>());
        views.add("a".into(), pending(), teller(&told, "a"));
        views.set_visible(false);
        assert!(views.running().is_empty());
        // a start that raced the hide
        views.add("b".into(), pending(), teller(&told, "b"));
        assert!(views.running().is_empty());
        assert_eq!(told.lock().unwrap().iter().map(|(i, _)| i.as_str()).collect::<Vec<_>>(), ["a", "b"]);
        views.set_visible(true);
        views.add("c".into(), pending(), teller(&told, "c"));
        assert_eq!(views.running(), vec!["c".to_string()]);
    }
}
