use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

async fn tick(ms: u64) {
    tokio::time::sleep(Duration::from_millis(ms)).await;
    for _ in 0..20 {
        tokio::task::yield_now().await;
    }
}

#[tokio::test(start_paused = true)]
async fn fires_once_500_ms_after_the_last_trigger_of_a_burst() {
    let n = Arc::new(AtomicUsize::new(0));
    let c = n.clone();
    let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
    burrowser_core::debounce::spawn(Duration::from_millis(500), rx, move || {
        c.fetch_add(1, Ordering::SeqCst);
    });
    for _ in 0..5 {
        tx.send(()).unwrap();
        tick(100).await;
    }
    assert_eq!(n.load(Ordering::SeqCst), 0, "still inside the burst");
    tick(450).await;
    assert_eq!(n.load(Ordering::SeqCst), 1);
    tick(2000).await;
    assert_eq!(n.load(Ordering::SeqCst), 1, "nothing new, nothing fired");
    tx.send(()).unwrap();
    tick(600).await;
    assert_eq!(n.load(Ordering::SeqCst), 2);
    tx.send(()).unwrap();
    drop(tx);
    tick(0).await;
    assert_eq!(n.load(Ordering::SeqCst), 3, "a pending burst fires when the senders go away");
}
