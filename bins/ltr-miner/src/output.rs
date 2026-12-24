//! What the program writes, written so that it never holds up mining.
//!
//! A write to standard error or output waits for as long as nobody takes it: a Windows console while text in it is
//! selected, a terminal whose output is held (Ctrl-S), a pipe whose reader has forgotten it. The miner's threads log
//! while they mine, so such a wait would stop them. [`Lines`] hands each line to a thread of its own that does the
//! waiting; when too many wait, new ones are dropped and counted.

use std::io::{self, Write};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::time::Duration;

/// Most lines waiting to be written.
const MAX_WAITING: usize = 1024;

enum Item {
    Text(Vec<u8>),
    /// Everything before it is written: tell the sender.
    Mark(mpsc::Sender<()>),
}

/// A writer that never waits; each `write` is one whole line (or several).
#[derive(Clone, Debug)]
pub struct Lines {
    tx: SyncSender<Item>,
    dropped: Arc<AtomicU64>,
}

impl std::fmt::Debug for Item {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Item")
    }
}

impl Lines {
    /// Write to `out` on a thread of its own.
    pub fn new(mut out: impl Write + Send + 'static) -> Self {
        let (tx, rx) = mpsc::sync_channel(MAX_WAITING);
        let dropped = Arc::new(AtomicU64::new(0));
        let lost = Arc::clone(&dropped);
        std::thread::spawn(move || {
            loop {
                let item = if let Ok(item) = rx.try_recv() {
                    item
                } else {
                    // All that waited is written: what was dropped came after it.
                    let n = lost.swap(0, Ordering::Relaxed);
                    if n > 0 {
                        let _ = writeln!(out, "({n} lines were not written: the output was held)");
                    }
                    let _ = out.flush();
                    let Ok(item) = rx.recv() else { return };
                    item
                };
                match item {
                    Item::Text(t) => {
                        let _ = out.write_all(&t);
                    }
                    Item::Mark(done) => {
                        let _ = out.flush();
                        let _ = done.send(());
                    }
                }
            }
        });
        Self { tx, dropped }
    }

    /// Write `text` and a line's end, and wait until everything is written, at most `wait`: before the program ends.
    pub fn finish(&self, text: &str, wait: Duration) {
        let mut line = text.as_bytes().to_vec();
        line.push(b'\n');
        let _ = self.tx.try_send(Item::Text(line));
        let (done, written) = mpsc::channel();
        if self.tx.try_send(Item::Mark(done)).is_ok() {
            let _ = written.recv_timeout(wait);
        }
    }
}

impl Write for Lines {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self.tx.try_send(Item::Text(buf.to_vec())) {
            Ok(()) | Err(TrySendError::Disconnected(_)) => {}
            Err(TrySendError::Full(_)) => {
                self.dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Mutex, PoisonError};

    use super::*;

    /// An output that takes nothing until its lock is free.
    #[derive(Clone, Default)]
    struct Held(Arc<Mutex<Vec<u8>>>);

    impl Write for Held {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn lines_are_written_in_order_and_a_held_output_holds_up_nobody() {
        let out = Held::default();
        let text = || {
            let bytes = out.0.lock().unwrap_or_else(PoisonError::into_inner).clone();
            String::from_utf8_lossy(&bytes).into_owned()
        };
        let mut lines = Lines::new(out.clone());
        lines.write_all(b"one\n").unwrap();
        lines.finish("two", Duration::from_secs(10));
        assert_eq!(text(), "one\ntwo\n");

        let hold = out.0.lock().unwrap_or_else(PoisonError::into_inner);
        for i in 0..2 * MAX_WAITING {
            lines.write_all(format!("{i}\n").as_bytes()).unwrap();
        }
        // The end of the program waits its time and no longer.
        lines.finish("not written", Duration::from_millis(100));
        drop(hold);
        // The queue empties; the lines that found it full are counted after it.
        for _ in 0..200 {
            if text().contains("lines were not written") {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(text().contains("lines were not written"), "{}", text());
        assert!(text().starts_with("one\ntwo\n0\n1\n2\n"));
        assert!(text().ends_with("lines were not written: the output was held)\n"));
    }
}
