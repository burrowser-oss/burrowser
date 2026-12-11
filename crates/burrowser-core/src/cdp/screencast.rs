//! A live view of one page: `Page.startScreencast` frames, acknowledged as they arrive and
//! handed on at a few frames per second, with a fallback to periodic captures when the
//! screencast goes quiet (a window that does not paint sends no frames).
//!
//! Nothing here reaches the page's JavaScript: the screencast and the fallback capture both read
//! the compositor (`Page.startScreencast`, `Page.captureScreenshot`), and neither activates or
//! shows the window.
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use tokio::sync::{broadcast, watch};
use tokio::time::Instant;

use super::page::PageGone;
use super::{CdpEvent, CdpSend};
use crate::error::Result;

/// How a live view is produced. Defaults: JPEG quality 55, every 15th compositor frame (about
/// 4 a second at 60 Hz, so the kernel encodes no more than that), at most 4 frames a second
/// handed on, fallback after 3 s without a frame, one capture every 2 s while in it. Measured on
/// the 158 kernel: 3.7 fps and about 5% of one core for the kernel on a page that animates
/// continuously (every 4th frame: 4 fps but about 12%).
#[derive(Debug, Clone)]
pub struct LiveViewOptions {
    /// Device pixels; the panel width times the screen's pixel ratio.
    pub max_width: u32,
    pub max_height: u32,
    pub quality: u8,
    pub every_nth_frame: u32,
    /// Frames closer together than this are merged (the newest one is kept and sent later).
    pub min_interval: Duration,
    /// No screencast frame for this long: switch to periodic captures.
    pub stall_after: Duration,
    /// Time between two captures in the fallback.
    pub poll_every: Duration,
}

impl Default for LiveViewOptions {
    fn default() -> Self {
        LiveViewOptions {
            max_width: 720,
            max_height: 1280,
            quality: 55,
            every_nth_frame: 15,
            min_interval: Duration::from_millis(250),
            stall_after: Duration::from_secs(3),
            poll_every: Duration::from_secs(2),
        }
    }
}

impl LiveViewOptions {
    pub fn with_width(max_width: u32) -> Self {
        let w = max_width.clamp(160, 1600);
        LiveViewOptions { max_width: w, max_height: w.saturating_mul(2), ..Default::default() }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveFrameSource {
    /// A screencast frame.
    Screencast,
    /// A capture taken because the screencast went quiet.
    Capture,
}

/// One picture of the page: a base64 JPEG (as CDP sends it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveFrame {
    pub jpeg_base64: String,
    pub source: LiveFrameSource,
    /// Counts up from 1 for each frame handed on.
    pub seq: u64,
}

/// Takes one capture of the page (the fallback), as a base64 JPEG.
pub type CaptureFn = Arc<dyn Fn() -> Pin<Box<dyn Future<Output = Result<String>> + Send>> + Send + Sync>;

/// The receiving end. Dropping it stops the screencast.
pub struct LiveView {
    rx: watch::Receiver<Option<LiveFrame>>,
}

impl LiveView {
    /// The newest frame not yet returned (frames in between are skipped). None once the view
    /// ended: the page went away or the connection closed.
    pub async fn next(&mut self) -> Option<LiveFrame> {
        loop {
            self.rx.changed().await.ok()?;
            if let Some(f) = self.rx.borrow_and_update().clone() {
                return Some(f);
            }
        }
    }
}

/// Starts a live view of the page behind `page` (its flattened CDP session `session_id`).
/// `events` are the connection's events; `gone` resolves when the page goes away.
pub fn start(
    page: Arc<dyn CdpSend>,
    session_id: String,
    events: broadcast::Receiver<CdpEvent>,
    gone: watch::Receiver<Option<PageGone>>,
    capture: CaptureFn,
    opts: LiveViewOptions,
) -> LiveView {
    let (tx, rx) = watch::channel(None);
    tokio::spawn(run(page, session_id, events, gone, capture, opts, tx));
    LiveView { rx }
}

struct Out {
    tx: watch::Sender<Option<LiveFrame>>,
    seq: u64,
    last_sent: Option<Instant>,
    pending: Option<(String, LiveFrameSource)>,
}

impl Out {
    /// Hands a frame on now. False when nobody listens any more.
    fn deliver(&mut self, jpeg_base64: String, source: LiveFrameSource) -> bool {
        self.seq += 1;
        self.last_sent = Some(Instant::now());
        self.tx.send(Some(LiveFrame { jpeg_base64, source, seq: self.seq })).is_ok()
    }

    /// Hands a frame on, or keeps it as the one to send when `min_interval` has passed.
    fn offer(&mut self, jpeg: String, source: LiveFrameSource, min_interval: Duration) -> bool {
        match self.last_sent {
            Some(at) if at.elapsed() < min_interval => {
                self.pending = Some((jpeg, source));
                true
            }
            _ => {
                self.pending = None;
                self.deliver(jpeg, source)
            }
        }
    }
}

async fn run(
    page: Arc<dyn CdpSend>,
    session_id: String,
    mut events: broadcast::Receiver<CdpEvent>,
    mut gone: watch::Receiver<Option<PageGone>>,
    capture: CaptureFn,
    opts: LiveViewOptions,
    tx: watch::Sender<Option<LiveFrame>>,
) {
    let mut out = Out { tx, seq: 0, last_sent: None, pending: None };
    let start_params = json!({
        "format": "jpeg",
        "quality": opts.quality,
        "maxWidth": opts.max_width,
        "maxHeight": opts.max_height,
        "everyNthFrame": opts.every_nth_frame.max(1),
    });
    let started = page.send("Page.startScreencast", start_params.clone()).await.is_ok();
    // Without a screencast, captures from the start.
    let mut next_poll = if started { Instant::now() + opts.stall_after } else { Instant::now() };

    loop {
        if gone.borrow().is_some() {
            break;
        }
        let flush_at = out.pending.as_ref().and(out.last_sent).map(|t| t + opts.min_interval);
        tokio::select! {
            biased;
            _ = out.tx.closed() => break,
            r = gone.changed() => if r.is_err() { break } else { continue },
            ev = events.recv() => match ev {
                Ok(e) if e.method == "Page.screencastFrame" && e.session_id.as_deref() == Some(session_id.as_str()) => {
                    // Ack first, so the next frame is not held up by what follows.
                    if let Some(n) = e.params.get("sessionId").and_then(Value::as_i64) {
                        let _ = page.send("Page.screencastFrameAck", json!({ "sessionId": n })).await;
                    }
                    let Some(data) = e.params.get("data").and_then(Value::as_str) else { continue };
                    next_poll = Instant::now() + opts.stall_after;
                    if !out.offer(data.to_string(), LiveFrameSource::Screencast, opts.min_interval) {
                        break;
                    }
                }
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    // Frames were missed and never acked; the browser stops sending once too
                    // many are unacked. Starting again resets that.
                    if started {
                        let _ = page.send("Page.stopScreencast", json!({})).await;
                        let _ = page.send("Page.startScreencast", start_params.clone()).await;
                    }
                }
                Err(broadcast::error::RecvError::Closed) => break,
            },
            _ = sleep_until_opt(flush_at) => {
                if let Some((jpeg, source)) = out.pending.take() {
                    if !out.deliver(jpeg, source) {
                        break;
                    }
                }
            }
            _ = tokio::time::sleep_until(next_poll) => {
                // Quiet for `stall_after` (or no screencast at all): take a capture now and
                // every `poll_every` until a screencast frame arrives again.
                next_poll = Instant::now() + opts.poll_every;
                if let Ok(jpeg) = (capture)().await {
                    if !out.offer(jpeg, LiveFrameSource::Capture, Duration::ZERO) {
                        break;
                    }
                }
            }
        }
    }
    if started && gone.borrow().is_none() {
        let _ = tokio::time::timeout(Duration::from_secs(2), page.send("Page.stopScreencast", json!({}))).await;
    }
}

async fn sleep_until_opt(at: Option<Instant>) {
    match at {
        Some(t) => tokio::time::sleep_until(t).await,
        None => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::CoreError;
    use async_trait::async_trait;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    #[derive(Default)]
    struct FakePage {
        calls: Mutex<Vec<(String, Value)>>,
        refuse_start: bool,
    }

    #[async_trait]
    impl CdpSend for FakePage {
        async fn send(&self, method: &str, params: Value) -> Result<Value> {
            self.calls.lock().unwrap().push((method.to_string(), params));
            if self.refuse_start && method == "Page.startScreencast" {
                return Err(CoreError::Cdp("no screencast".into()));
            }
            Ok(json!({}))
        }
    }

    impl FakePage {
        fn methods(&self) -> Vec<String> {
            self.calls.lock().unwrap().iter().map(|c| c.0.clone()).collect()
        }
        fn count(&self, m: &str) -> usize {
            self.methods().iter().filter(|x| *x == m).count()
        }
        fn params(&self, m: &str) -> Vec<Value> {
            self.calls.lock().unwrap().iter().filter(|c| c.0 == m).map(|c| c.1.clone()).collect()
        }
    }

    struct Rig {
        page: Arc<FakePage>,
        events: broadcast::Sender<CdpEvent>,
        gone: watch::Sender<Option<PageGone>>,
        captures: Arc<AtomicUsize>,
        view: LiveView,
    }

    fn rig(refuse_start: bool) -> Rig {
        let page = Arc::new(FakePage { refuse_start, ..Default::default() });
        let (events, ev_rx) = broadcast::channel(64);
        let (gone, gone_rx) = watch::channel(None);
        let captures = Arc::new(AtomicUsize::new(0));
        let c = captures.clone();
        let capture: CaptureFn = Arc::new(move || {
            let n = c.fetch_add(1, Ordering::SeqCst) + 1;
            Box::pin(async move { Ok(format!("capture{n}")) })
        });
        let view = start(page.clone(), "S".into(), ev_rx, gone_rx, capture, LiveViewOptions::with_width(700));
        Rig { page, events, gone, captures, view }
    }

    fn frame(events: &broadcast::Sender<CdpEvent>, session: &str, n: i64, data: &str) {
        let _ = events.send(CdpEvent {
            method: "Page.screencastFrame".into(),
            params: json!({ "data": data, "sessionId": n, "metadata": {} }),
            session_id: Some(session.into()),
        });
    }

    async fn settle() {
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test(start_paused = true)]
    async fn starts_a_jpeg_screencast_sized_for_the_panel() {
        let r = rig(false);
        settle().await;
        let p = r.page.params("Page.startScreencast");
        assert_eq!(p.len(), 1);
        assert_eq!(p[0]["format"], "jpeg");
        assert_eq!(p[0]["maxWidth"], 700);
        assert!((50..=60).contains(&p[0]["quality"].as_u64().unwrap()));
        assert!(p[0]["everyNthFrame"].as_u64().unwrap() >= 2);
        // nothing that runs in the page or brings the window forward
        assert!(r.page.methods().iter().all(|m| m.starts_with("Page.")));
        drop(r.view);
    }

    #[tokio::test(start_paused = true)]
    async fn acks_every_frame_and_hands_it_on() {
        let mut r = rig(false);
        settle().await;
        frame(&r.events, "S", 7, "f1");
        let f = r.view.next().await.unwrap();
        assert_eq!((f.jpeg_base64.as_str(), f.source, f.seq), ("f1", LiveFrameSource::Screencast, 1));
        assert_eq!(r.page.params("Page.screencastFrameAck"), vec![json!({ "sessionId": 7 })]);
    }

    #[tokio::test(start_paused = true)]
    async fn ignores_frames_of_other_sessions() {
        let r = rig(false);
        settle().await;
        frame(&r.events, "OTHER", 1, "x");
        settle().await;
        assert_eq!(r.page.count("Page.screencastFrameAck"), 0);
        assert!(r.view.rx.borrow().is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn merges_bursts_to_a_few_frames_a_second_and_keeps_the_newest() {
        let mut r = rig(false);
        settle().await;
        frame(&r.events, "S", 1, "a");
        assert_eq!(r.view.next().await.unwrap().jpeg_base64, "a");
        // three more within 250 ms: all acked, only the last one goes out, after the interval
        for (n, d) in [(2, "b"), (3, "c"), (4, "d")] {
            tokio::time::advance(Duration::from_millis(40)).await;
            frame(&r.events, "S", n, d);
            settle().await;
        }
        assert_eq!(r.page.count("Page.screencastFrameAck"), 4);
        let t = Instant::now();
        let f = r.view.next().await.unwrap();
        assert_eq!((f.jpeg_base64.as_str(), f.seq), ("d", 2));
        assert!(t.elapsed() <= Duration::from_millis(250));
    }

    #[tokio::test(start_paused = true)]
    async fn falls_back_to_captures_when_no_frame_comes_for_3_s() {
        let mut r = rig(false);
        settle().await;
        // no screencast frame at all
        tokio::time::advance(Duration::from_millis(2900)).await;
        settle().await;
        assert_eq!(r.captures.load(Ordering::SeqCst), 0);
        tokio::time::advance(Duration::from_millis(200)).await;
        let f = r.view.next().await.unwrap();
        assert_eq!((f.jpeg_base64.as_str(), f.source), ("capture1", LiveFrameSource::Capture));
        // then every 2 s
        tokio::time::advance(Duration::from_millis(2000)).await;
        assert_eq!(r.view.next().await.unwrap().jpeg_base64, "capture2");
        // a screencast frame ends the fallback
        frame(&r.events, "S", 1, "live");
        assert_eq!(r.view.next().await.unwrap().jpeg_base64, "live");
        let before = r.captures.load(Ordering::SeqCst);
        tokio::time::advance(Duration::from_millis(2500)).await;
        settle().await;
        assert_eq!(r.captures.load(Ordering::SeqCst), before, "no capture while frames are fresh");
    }

    #[tokio::test(start_paused = true)]
    async fn a_quiet_screencast_after_frames_also_falls_back() {
        let mut r = rig(false);
        settle().await;
        frame(&r.events, "S", 1, "a");
        r.view.next().await.unwrap();
        tokio::time::advance(Duration::from_millis(3100)).await;
        assert_eq!(r.view.next().await.unwrap().source, LiveFrameSource::Capture);
    }

    #[tokio::test(start_paused = true)]
    async fn without_a_screencast_it_captures_right_away() {
        let mut r = rig(true);
        let f = r.view.next().await.unwrap();
        assert_eq!(f.source, LiveFrameSource::Capture);
        drop(r.view);
        settle().await;
        // never started, so nothing to stop
        assert_eq!(r.page.count("Page.stopScreencast"), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn missed_frames_restart_the_screencast() {
        let mut r = rig(false);
        settle().await;
        // more events than the channel holds, before the loop reads any: it lags
        for n in 0..100 {
            frame(&r.events, "S", n, "x");
        }
        frame(&r.events, "S", 100, "last");
        settle().await;
        assert_eq!(r.page.count("Page.startScreencast"), 2);
        assert_eq!(r.page.count("Page.stopScreencast"), 1);
        let mut last = String::new();
        while let Ok(Some(f)) = tokio::time::timeout(Duration::from_millis(300), r.view.next()).await {
            last = f.jpeg_base64;
        }
        assert_eq!(last, "last");
    }

    #[tokio::test(start_paused = true)]
    async fn dropping_the_view_stops_the_screencast() {
        let r = rig(false);
        settle().await;
        drop(r.view);
        settle().await;
        assert_eq!(r.page.count("Page.stopScreencast"), 1);
        // and no capture runs afterwards
        tokio::time::advance(Duration::from_secs(10)).await;
        settle().await;
        assert_eq!(r.captures.load(Ordering::SeqCst), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn ends_when_the_page_goes_away() {
        let mut r = rig(false);
        settle().await;
        r.gone.send_replace(Some(PageGone { crashed: false }));
        assert!(r.view.next().await.is_none());
        settle().await;
        // a closed page needs no stop
        assert_eq!(r.page.count("Page.stopScreencast"), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn ends_when_the_connection_closes() {
        let mut r = rig(false);
        settle().await;
        drop(r.events);
        assert!(r.view.next().await.is_none());
    }
}
