//! Shared "current state" + change notification for BLE / SSE consumers.

use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Meta {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub genre: String,
    pub bpm: Option<f64>,
}

#[derive(Clone, Debug, Default)]
pub struct Snapshot {
    /// Wrapping u16 sequence number (increments on every published state).
    pub seq: u16,
    pub meta: Meta,
    pub art: Option<Arc<Vec<u8>>>,
    /// Internal monotonic version (never wraps in practice). 0 = nothing published yet.
    pub version: u64,
    /// When the track change behind this state arrived ("meta in"), for latency logs.
    pub t_in: Option<Instant>,
}

impl Snapshot {
    pub fn meta_json(&self) -> String {
        meta_json(self.seq, &self.meta, self.art.is_some())
    }
}

pub fn meta_json(seq: u16, m: &Meta, has_art: bool) -> String {
    let bpm = match m.bpm {
        Some(b) if b.is_finite() && b > 0.0 => serde_json::json!((b * 100.0).round() / 100.0),
        _ => serde_json::Value::Null,
    };
    serde_json::json!({
        "seq": seq,
        "title": m.title,
        "artist": m.artist,
        "album": m.album,
        "genre": m.genre,
        "bpm": bpm,
        "hasArt": has_art,
    })
    .to_string()
}

pub struct Hub {
    inner: Mutex<Snapshot>,
    cv: Condvar,
    /// Incremented by poke() so waiters wake up even without a state change.
    pokes: std::sync::atomic::AtomicU64,
}

impl Hub {
    pub fn new() -> Arc<Hub> {
        Arc::new(Hub { inner: Mutex::new(Snapshot::default()), cv: Condvar::new(), pokes: Default::default() })
    }

    /// Publish a new state. Increments seq (wrapping) and wakes all waiters.
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn publish(&self, meta: Meta, art: Option<Arc<Vec<u8>>>) -> Snapshot {
        self.publish_at(meta, art, None)
    }

    /// Like `publish`, remembering when the underlying track change arrived.
    pub fn publish_at(&self, meta: Meta, art: Option<Arc<Vec<u8>>>, t_in: Option<Instant>) -> Snapshot {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        g.seq = g.seq.wrapping_add(1);
        g.version += 1;
        g.meta = meta;
        g.art = art;
        g.t_in = t_in;
        let s = g.clone();
        drop(g);
        self.cv.notify_all();
        s
    }

    pub fn snapshot(&self) -> Snapshot {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn version(&self) -> u64 {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).version
    }

    /// Wait until version != `since` or timeout. Returns the current snapshot.
    pub fn wait_change(&self, since: u64, timeout: Duration) -> Snapshot {
        use std::sync::atomic::Ordering;
        let g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let p0 = self.pokes.load(Ordering::SeqCst);
        let (g, _) = self
            .cv
            .wait_timeout_while(g, timeout, |s| s.version == since && self.pokes.load(Ordering::SeqCst) == p0)
            .unwrap_or_else(|e| e.into_inner());
        g.clone()
    }

    /// Wake waiters without changing state (e.g. BLE resend request).
    #[cfg_attr(not(windows), allow(dead_code))]
    pub fn poke(&self) {
        // take the lock so a waiter can't miss the poke between its check and wait
        let _g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        self.pokes.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.cv.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn poke_wakes_waiter() {
        let hub = Hub::new();
        let h2 = hub.clone();
        let t = std::thread::spawn(move || {
            let t0 = std::time::Instant::now();
            h2.wait_change(0, Duration::from_secs(10));
            t0.elapsed()
        });
        std::thread::sleep(Duration::from_millis(100));
        hub.poke();
        assert!(t.join().unwrap() < Duration::from_secs(5));
    }

    #[test]
    fn seq_wraps_and_json() {
        let hub = Hub::new();
        {
            let mut g = hub.inner.lock().unwrap();
            g.seq = u16::MAX;
        }
        let s = hub.publish(Meta { title: "t\"x".into(), bpm: Some(140.0), ..Default::default() }, None);
        assert_eq!(s.seq, 0);
        let v: serde_json::Value = serde_json::from_str(&s.meta_json()).unwrap();
        assert_eq!(v["title"], "t\"x");
        assert_eq!(v["bpm"], 140.0);
        assert_eq!(v["hasArt"], false);
        let s2 = hub.publish(Meta::default(), Some(Arc::new(vec![1])));
        let v: serde_json::Value = serde_json::from_str(&s2.meta_json()).unwrap();
        assert_eq!(v["seq"], 1);
        assert!(v["bpm"].is_null());
        assert_eq!(v["hasArt"], true);
    }
}
