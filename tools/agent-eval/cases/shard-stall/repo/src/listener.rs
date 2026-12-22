//! Idle connection handlers. They have nothing to do in a batch run.

use tokio::sync::watch;

/// Waits for the shutdown signal.
pub async fn listen(mut stopped: watch::Receiver<bool>) {
    while !*stopped.borrow_and_update() {
        if stopped.changed().await.is_err() {
            return;
        }
    }
}
