//! Track-change pipeline: dedupe -> collection lookup -> artwork (worker thread) -> Hub.

use crate::hub::{Hub, Meta};
use crate::art::ArtResult;
use crate::fsindex::MusicFiles;
use crate::nml::{normalize, Collection};
use crate::ogg::TrackInfo;
use std::collections::{HashMap, VecDeque};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How long we hold back the meta waiting for artwork before publishing without it.
/// Artwork from a local disk normally takes ~12-25ms; viewers keep showing the old
/// track until the new art arrives, so a long hold only adds latency.
const ART_WAIT: Duration = Duration::from_millis(1500);
const ART_CACHE: usize = 64;

pub enum Msg {
    Track(TrackInfo, &'static str),
    ArtDone { gen: u64, key: String, art: Option<Arc<Vec<u8>>>, src: String, ms: u128, cacheable: bool, retryable: bool, scans: usize },
    IndexReady,
    /// The filesystem index was (re)built.
    FsIndexReady,
}

/// What the art worker needs for one track.
#[derive(Clone)]
struct ArtJob {
    /// Paths from collection.nml (may be empty / point to missing files).
    paths: Vec<String>,
    title: String,
    artist: String,
}

/// Called (on the loader thread) after collection.nml was (re)loaded: update the
/// music roots for the filesystem fallback, then tell the pipeline.
pub fn collection_loaded(coll: &Collection, music: &Arc<MusicFiles>, tx: &Sender<Msg>) {
    if let Some(idx) = coll.index() {
        music.set_collection_paths(idx.entries.iter().map(|e| e.path.as_str()));
    }
    let _ = tx.send(Msg::IndexReady);
}

/// Collection paths first; if none of them exists (track imported after Traktor last
/// saved collection.nml, or moved), the filesystem index by title.
/// Returns (result, note for "not found", retryable after an fs rescan).
fn find_art(job: &ArtJob, music: &Arc<MusicFiles>, max_px: u32, max_bytes: usize, allow_rescan: bool) -> (ArtResult, String, bool) {
    let existing: Vec<String> = job.paths.iter().filter(|p| !p.is_empty() && std::path::Path::new(p).is_file()).cloned().collect();
    if !existing.is_empty() {
        return (crate::art::load_art(&existing, max_px, max_bytes), String::new(), false);
    }
    let why_nml = if job.paths.is_empty() { "not in collection" } else { "collection path missing" };
    let (cands, exact) = music.lookup(&job.title);
    let refs: Vec<&str> = cands.iter().map(|s| s.as_str()).collect();
    let picks = crate::fsindex::choose_candidates(&refs, exact, &job.artist, crate::fsindex::read_tag_artists);
    if picks.is_empty() {
        let mut why = if music.index().is_none() {
            format!("{why_nml}, fs-index not ready")
        } else if cands.is_empty() {
            format!("{why_nml}, fs-index miss")
        } else {
            format!("{why_nml}, fs-index: no artist match ({} files)", cands.len())
        };
        if allow_rescan && cands.is_empty() && music.request_rescan() {
            why.push_str("; rescanning");
        }
        return (ArtResult::NotFound, why, true);
    }
    // all artist-matched files in order, so e.g. an art-less .wav doesn't hide an .mp3 with art
    let mut err: Option<String> = None;
    for pick in &picks {
        match crate::art::load_art(std::slice::from_ref(pick), max_px, max_bytes) {
            ArtResult::Found(s, a) => {
                crate::log(&format!("art: fs-index -> {pick}"));
                return (ArtResult::Found(format!("{s} via fs-index"), a), String::new(), false);
            }
            ArtResult::NotFound => {}
            ArtResult::Error(e) => err = Some(e),
        }
    }
    match err {
        Some(e) => (ArtResult::Error(e), String::new(), false),
        None => (ArtResult::NotFound, format!("fs-index: {} file(s) without art", picks.len()), false),
    }
}

pub struct Pipeline {
    hub: Arc<Hub>,
    coll: Arc<Collection>,
    music: Arc<MusicFiles>,
    tx: Sender<Msg>,
    art_max_px: u32,
    art_max_bytes: usize,
    last_raw: Option<TrackInfo>,
    gen: u64,
    meta: Meta,
    found_entry: bool,
    /// Some(deadline) while waiting for artwork before first publish.
    pending: Option<Instant>,
    published_with_art: bool,
    /// When the current track's metadata arrived from Traktor.
    t_in: Option<Instant>,
    cache: HashMap<String, Option<Arc<Vec<u8>>>>,
    cache_order: VecDeque<String>,
    /// Current track's art job (for retrying after an fs rescan).
    cur_job: Option<(ArtJob, String)>,
    /// The current track's art was not found but an fs rescan may find it.
    cur_retryable: bool,
    /// An art worker for the current gen is running.
    art_in_flight: bool,
}

impl Pipeline {
    pub fn new(hub: Arc<Hub>, coll: Arc<Collection>, music: Arc<MusicFiles>, tx: Sender<Msg>, art_max_px: u32, art_max_bytes: usize) -> Self {
        Pipeline {
            hub,
            coll,
            music,
            tx,
            art_max_px,
            art_max_bytes,
            last_raw: None,
            gen: 0,
            meta: Meta::default(),
            found_entry: false,
            pending: None,
            published_with_art: false,
            t_in: None,
            cache: HashMap::new(),
            cache_order: VecDeque::new(),
            cur_job: None,
            cur_retryable: false,
            art_in_flight: false,
        }
    }

    pub fn run(mut self, rx: Receiver<Msg>) {
        loop {
            let msg = match self.pending {
                Some(deadline) => {
                    let now = Instant::now();
                    if now >= deadline {
                        self.pending = None;
                        self.publish(None, "art: 読み込み中… (遅延)");
                        continue;
                    }
                    match rx.recv_timeout(deadline - now) {
                        Ok(m) => m,
                        Err(RecvTimeoutError::Timeout) => continue,
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                }
                None => match rx.recv() {
                    Ok(m) => m,
                    Err(_) => return,
                },
            };
            // a bug in one message must never kill the pipeline thread
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| self.handle(msg))).is_err() {
                crate::log("pipeline: panic while handling a message (ignored)");
                self.pending = None;
            }
        }
    }

    fn handle(&mut self, msg: Msg) {
        match msg {
            Msg::Track(info, via) => self.on_track(info, via),
            Msg::ArtDone { gen, key, art, src, ms, cacheable, retryable, scans } => {
                if cacheable {
                    self.cache_put(key, art.clone());
                }
                if gen != self.gen {
                    return;
                }
                self.art_in_flight = false;
                self.cur_retryable = art.is_none() && retryable;
                // a scan finished while this lookup ran: its FsIndexReady may have been
                // skipped (pending), so retry now against the new index
                let rescanned = self.music.scan_count() != scans;
                let note = match &art {
                    Some(a) => format!("art: {}KB ({src}, {ms}ms)", a.len().div_ceil(1024)),
                    None if src.is_empty() => format!("art: not found ({ms}ms)"),
                    None => format!("art: not found — {src} ({ms}ms)"),
                };
                if self.pending.take().is_some() {
                    self.publish(art, &note);
                } else if art.is_some() && !self.published_with_art {
                    // late artwork: publish again with a new seq
                    self.publish(art, &format!("{note} [late]"));
                }
                if rescanned {
                    self.retry_after_scan();
                }
            }
            Msg::FsIndexReady => self.retry_after_scan(),
            Msg::IndexReady => {
                if let Some(raw) = self.last_raw.clone() {
                    if !self.found_entry {
                        self.resolve_and_go(raw, false);
                    }
                }
            }
        }
    }

    fn on_track(&mut self, info: TrackInfo, via: &str) {
        if info.is_empty() || self.last_raw.as_ref() == Some(&info) {
            return;
        }
        crate::log(&format!("meta in ({via}): {} - {}", info.artist, info.title));
        self.last_raw = Some(info.clone());
        self.t_in = Some(Instant::now());
        self.resolve_and_go(info, true);
    }

    fn resolve_and_go(&mut self, info: TrackInfo, always_publish: bool) {
        if self.coll.needs_reload() {
            crate::log("collection.nml changed; reloading in background");
            let (tx, coll, music) = (self.tx.clone(), self.coll.clone(), self.music.clone());
            self.coll.start_load(move |r| {
                if r.is_ok() {
                    collection_loaded(&coll, &music, &tx);
                }
            });
        }
        let mut meta = Meta {
            title: info.title.clone(),
            artist: info.artist.clone(),
            album: info.album.clone(),
            genre: info.genre.clone(),
            bpm: None,
        };
        let mut paths: Vec<String> = Vec::new();
        let mut found = false;
        if let Some(idx) = self.coll.index() {
            let hits = idx.lookup(&info.title, &info.artist);
            if !hits.is_empty() {
                found = true;
                // duplicates (e.g. .m4a + .mp3): take the first non-empty value of each field
                let first = |f: fn(&crate::nml::Entry) -> &String| {
                    hits.iter().map(|e| f(e)).find(|v| !v.is_empty()).cloned().unwrap_or_default()
                };
                if meta.album.is_empty() {
                    meta.album = first(|e| &e.album);
                }
                if meta.genre.is_empty() {
                    meta.genre = first(|e| &e.genre);
                }
                if meta.artist.is_empty() {
                    meta.artist = first(|e| &e.artist);
                }
                meta.bpm = hits.iter().find_map(|e| e.bpm);
            }
            paths = hits.iter().map(|e| e.path.clone()).filter(|p| !p.is_empty()).collect();
        }
        if !always_publish && !found {
            return;
        }
        self.gen += 1;
        self.found_entry = found;
        self.meta = meta;
        self.published_with_art = false;
        self.cur_retryable = false;
        self.cur_job = None;
        self.art_in_flight = false;
        let key = if paths.is_empty() {
            format!("fs:{}\u{1f}{}", normalize(&info.title), normalize(&info.artist))
        } else {
            paths.join("|")
        };
        if let Some(cached) = self.cache.get(&key).cloned() {
            self.pending = None;
            let note = match &cached {
                Some(a) => format!("art: {}KB (cached)", a.len().div_ceil(1024)),
                None => "art: not found (cached)".to_string(),
            };
            self.publish(cached, &note);
            return;
        }
        let job = ArtJob { paths, title: info.title.clone(), artist: info.artist.clone() };
        self.cur_job = Some((job.clone(), key.clone()));
        self.pending = Some(Instant::now() + ART_WAIT);
        self.spawn_art(job, key, true);
    }

    /// The fs index was rebuilt: look again for the current track's missing art.
    fn retry_after_scan(&mut self) {
        if self.cur_retryable && !self.published_with_art && !self.art_in_flight && self.pending.is_none() {
            if let Some((job, key)) = self.cur_job.clone() {
                self.cur_retryable = false;
                self.spawn_art(job, key, false);
            }
        }
    }

    fn spawn_art(&mut self, job: ArtJob, key: String, allow_rescan: bool) {
        let (gen, tx, max_px, max_bytes, music) = (self.gen, self.tx.clone(), self.art_max_px, self.art_max_bytes, self.music.clone());
        let spawned = std::thread::Builder::new().name("art".into()).spawn(move || {
            let t0 = Instant::now();
            crate::art::lower_thread_priority();
            let scans = music.scan_count();
            let (r, why, retryable) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| find_art(&job, &music, max_px, max_bytes, allow_rescan)))
                .unwrap_or_else(|_| (ArtResult::Error("panic".into()), String::new(), false));
            let (src, art, cacheable) = match r {
                ArtResult::Found(s, a) => (s, Some(Arc::new(a)), true),
                ArtResult::NotFound => (why, None, !retryable),
                ArtResult::Error(e) => (format!("error: {e}"), None, false),
            };
            let _ = tx.send(Msg::ArtDone { gen, key, art, src, ms: t0.elapsed().as_millis(), cacheable, retryable, scans });
        });
        self.art_in_flight = spawned.is_ok();
        if spawned.is_err() && self.pending.take().is_some() {
            self.publish(None, "art: thread spawn failed");
        }
    }

    fn cache_put(&mut self, key: String, art: Option<Arc<Vec<u8>>>) {
        if self.cache.insert(key.clone(), art).is_none() {
            self.cache_order.push_back(key);
            while self.cache_order.len() > ART_CACHE {
                if let Some(old) = self.cache_order.pop_front() {
                    self.cache.remove(&old);
                }
            }
        }
    }

    fn publish(&mut self, art: Option<Arc<Vec<u8>>>, note: &str) {
        self.published_with_art = art.is_some();
        let s = self.hub.publish_at(self.meta.clone(), art, self.t_in);
        let m = &s.meta;
        let who = if m.artist.is_empty() { m.title.clone() } else { format!("{} - {}", m.artist, m.title) };
        let bpm = m.bpm.map(|b| format!("  {b:.1}bpm")).unwrap_or_default();
        let since = self.t_in.map(|t| format!("  (+{}ms since meta in)", t.elapsed().as_millis())).unwrap_or_default();
        crate::log(&format!("▶ {who}{bpm}  [{note}]  seq={}{since}", s.seq));
    }
}
