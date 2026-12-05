use std::sync::{Arc, Mutex};

use tokio::io::AsyncReadExt;
use tokio::task::JoinHandle;
use wasmer_wasix::Pipe;

/// One output stream, drained as the program writes so it never blocks: the first and last
/// halves of `cap` bytes are kept, everything between is counted.
#[derive(Default)]
struct Kept {
    head: Vec<u8>,
    tail: Vec<u8>,
    omitted: u64,
}

pub(crate) struct Captured {
    pub bytes: Vec<u8>,
    pub omitted: u64,
}

pub(crate) struct Capture {
    kept: Arc<Mutex<Kept>>,
    drain: JoinHandle<()>,
}

impl Capture {
    pub(crate) fn start(mut reader: Pipe, cap: usize) -> Self {
        let kept = Arc::new(Mutex::new(Kept::default()));
        let sink = kept.clone();
        let half = (cap / 2).max(1);
        let drain = tokio::spawn(async move {
            let mut buffer = vec![0u8; 16 * 1024];
            loop {
                let read = match reader.read(&mut buffer).await {
                    Ok(0) | Err(_) => break,
                    Ok(read) => read,
                };
                let mut kept = sink.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                let mut chunk = &buffer[..read];
                let room = half.saturating_sub(kept.head.len());
                let into_head = room.min(chunk.len());
                kept.head.extend_from_slice(&chunk[..into_head]);
                chunk = &chunk[into_head..];
                kept.tail.extend_from_slice(chunk);
                if kept.tail.len() > half {
                    let excess = kept.tail.len() - half;
                    kept.tail.drain(..excess);
                    kept.omitted += excess as u64;
                }
            }
        });
        Self { kept, drain }
    }

    /// What was kept once the writer closed, or after `grace` if a leftover process still
    /// holds the pipe open.
    pub(crate) async fn finish(self, grace: std::time::Duration) -> Captured {
        let mut drain = self.drain;
        if tokio::time::timeout(grace, &mut drain).await.is_err() {
            drain.abort();
        }
        let mut kept = self
            .kept
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut bytes = std::mem::take(&mut kept.head);
        bytes.append(&mut kept.tail);
        Captured {
            bytes,
            omitted: kept.omitted,
        }
    }
}
