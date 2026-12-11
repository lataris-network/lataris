//! The request to stop that the programs wait for: what a service's supervisor, a terminal or the
//! operating system sends. Needs a running tokio runtime.

/// Ends when this program is asked to stop. On unix: Ctrl-C (SIGINT) or SIGTERM.
#[cfg(unix)]
pub async fn signal() {
    let ctrl_c = tokio::signal::ctrl_c();
    match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
        Ok(mut term) => {
            tokio::select! {
                _ = ctrl_c => {}
                _ = term.recv() => {}
            }
        }
        Err(_) => {
            let _ = ctrl_c.await;
        }
    }
}

/// Ends when this program is asked to stop. On Windows: Ctrl-C; Ctrl-Break (what the desktop app
/// sends, as SIGTERM elsewhere); the console window closing; and the system shutting down (to a
/// service). After a close or a shutdown the system ends the process within seconds, so the program
/// has that long to flush.
#[cfg(windows)]
pub async fn signal() {
    use tokio::signal::windows::{ctrl_break, ctrl_close, ctrl_shutdown};
    let ctrl_c = tokio::signal::ctrl_c();
    match (ctrl_break(), ctrl_close(), ctrl_shutdown()) {
        (Ok(mut brk), Ok(mut close), Ok(mut shutdown)) => {
            tokio::select! {
                _ = ctrl_c => {}
                _ = brk.recv() => {}
                _ = close.recv() => {}
                _ = shutdown.recv() => {}
            }
        }
        _ => {
            let _ = ctrl_c.await;
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]
    use rustix::process::{Signal, getpid, kill_process};
    use std::time::Duration;

    #[tokio::test]
    async fn sigterm_ends_the_wait() {
        let waiting = tokio::spawn(super::signal());
        // The handler is installed when the task first runs; let it.
        tokio::time::sleep(Duration::from_millis(200)).await;
        kill_process(getpid(), Signal::TERM).unwrap();
        tokio::time::timeout(Duration::from_secs(10), waiting)
            .await
            .expect("SIGTERM was not taken as a request to stop")
            .unwrap();
    }
}
