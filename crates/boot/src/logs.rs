//! Bounded per-app stdout/stderr ring buffer for host diagnostics (`waos ext`).
//!
//! Captures output written by managed apps without letting a noisy process grow memory
//! unboundedly. Reading logs is strictly read-only and never wakes suspended apps.

use std::collections::{HashMap, VecDeque};
use std::io;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use waos_cap_terminal::{Terminal, terminal_writer};
use waos_kernel::{ByteWriter, Object};

/// Default per-app ring buffer capacity (256 KiB).
pub const DEFAULT_APP_LOG_CAPACITY: usize = 256 * 1024;

/// Bounded per-app stdout/stderr log registry owned by [`crate::System`].
pub struct LogRegistry {
    capacity_per_app: usize,
    apps: Mutex<HashMap<String, VecDeque<u8>>>,
}

impl Default for LogRegistry {
    fn default() -> Self {
        Self::new(DEFAULT_APP_LOG_CAPACITY)
    }
}

impl LogRegistry {
    pub fn new(capacity_per_app: usize) -> Self {
        Self {
            capacity_per_app: capacity_per_app.max(1024),
            apps: Mutex::new(HashMap::new()),
        }
    }

    /// Appends `bytes` into `app_id`'s ring buffer, evicting oldest bytes beyond capacity.
    pub fn append(&self, app_id: &str, bytes: &[u8]) {
        if bytes.is_empty() {
            return;
        }
        let mut apps = self.apps.lock().unwrap_or_else(|p| p.into_inner());
        let buf = apps.entry(app_id.to_owned()).or_default();
        let cap = self.capacity_per_app;
        if bytes.len() >= cap {
            buf.clear();
            buf.extend(&bytes[bytes.len() - cap..]);
            return;
        }
        let overflow = (buf.len() + bytes.len()).saturating_sub(cap);
        if overflow > 0 {
            buf.drain(..overflow);
        }
        buf.extend(bytes);
    }

    /// Reads up to `tail_bytes` (or the whole buffer if `None`) for `app_id` as lossy UTF-8.
    pub fn read(&self, app_id: &str, tail_bytes: Option<usize>) -> String {
        let apps = self.apps.lock().unwrap_or_else(|p| p.into_inner());
        let Some(buf) = apps.get(app_id) else {
            return String::new();
        };
        let total = buf.len();
        let take = tail_bytes.map_or(total, |n| n.min(total));
        let skip = total - take;
        let bytes: Vec<u8> = buf.iter().skip(skip).copied().collect();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    /// Wraps a stdio `ByteWriter` [`Object`] (preserving any sibling [`Terminal`] interface) so
    /// writes mirror into this registry while forwarding to the underlying writer.
    pub(crate) fn tee_writer(self: &Arc<Self>, app_id: &str, object: Object) -> Object {
        let Some(inner) = object.get::<dyn ByteWriter>() else {
            return object;
        };
        let tee: Arc<dyn ByteWriter> = Arc::new(TeeByteWriter {
            inner,
            logs: Arc::clone(self),
            app_id: app_id.to_owned(),
        });
        match object.get::<dyn Terminal>() {
            Some(terminal) => terminal_writer(tee, terminal),
            None => Object::from(tee),
        }
    }
}

struct TeeByteWriter {
    inner: Arc<dyn ByteWriter>,
    logs: Arc<LogRegistry>,
    app_id: String,
}

#[async_trait]
impl ByteWriter for TeeByteWriter {
    async fn write_chunk(&self, bytes: Vec<u8>) -> io::Result<()> {
        self.logs.append(&self.app_id, &bytes);
        self.inner.write_chunk(bytes).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_buffer_bounds_memory_and_reads_tail() {
        let logs = LogRegistry::new(1024);
        logs.append("demo", &vec![b'a'; 900]);
        logs.append("demo", &vec![b'b'; 300]);
        let full = logs.read("demo", None);
        assert_eq!(full.len(), 1024);
        assert!(full.ends_with(&"b".repeat(300)));
        assert_eq!(logs.read("demo", Some(10)), "bbbbbbbbbb");
    }
}
