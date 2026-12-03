//! Filesystem fallback for artwork.
//!
//! Traktor writes collection.nml only when it quits, so tracks imported after the last
//! save are missing from the NML index. We walk the music folders (derived from the
//! collection, plus `music_dirs` from the config) in the background and index audio
//! files by their (normalized) filename stem, which iTunes / most taggers name after
//! the track title.

use crate::nml::normalize;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

pub const AUDIO_EXTS: &[&str] = &["mp3", "m4a", "flac", "wav", "aiff", "aif", "ogg", "opus", "aac", "alac"];

/// After a lookup miss, rescan at most this often.
pub const RESCAN_MIN_INTERVAL: Duration = Duration::from_secs(60);
/// Background periodic rescan.
pub const PERIODIC_RESCAN: Duration = Duration::from_secs(600);
/// A truncated filename stem must be at least this many chars to count as a prefix match.
const MIN_PREFIX_CHARS: usize = 8;
const MAX_DEPTH: usize = 16;
const MAX_AUTO_ROOTS: usize = 8;

/// Match key for titles / filename stems: NFKC + lowercase + collapsed whitespace, with
/// characters that are illegal in Windows filenames (which iTunes replaces with `_`)
/// folded to `_`, and trailing dots/spaces removed.
pub fn fs_key(s: &str) -> String {
    let n: String = normalize(s)
        .chars()
        .map(|c| if matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '_') { '_' } else { c })
        .collect();
    n.trim_end_matches(['.', ' ']).trim().to_string()
}

/// Strip a leading track number: `05 `, `1-05 `, `05. `, `05 - `. None if there is none
/// (or nothing would remain).
pub fn strip_track_no(stem: &str) -> Option<&str> {
    let b = stem.as_bytes();
    let digits = |i: &mut usize| {
        let st = *i;
        while *i < b.len() && b[*i].is_ascii_digit() {
            *i += 1;
        }
        *i - st
    };
    let mut i = 0;
    if !(1..=3).contains(&digits(&mut i)) {
        return None;
    }
    if i < b.len() && b[i] == b'-' {
        let mut j = i + 1;
        if (1..=3).contains(&digits(&mut j)) {
            i = j;
        }
    }
    if i < b.len() && b[i] == b'.' {
        i += 1;
    }
    let sp = i;
    while i < b.len() && b[i] == b' ' {
        i += 1;
    }
    if i == sp {
        return None;
    }
    if i + 1 < b.len() && b[i] == b'-' && b[i + 1] == b' ' {
        i += 2;
        while i < b.len() && b[i] == b' ' {
            i += 1;
        }
    }
    let rest = &stem[i..];
    if rest.trim().is_empty() {
        None
    } else {
        Some(rest)
    }
}

/// Last path component / everything before it, for both `\` and `/` separators
/// (collection paths are Windows paths even when tests run on Linux).
fn split_last(p: &str) -> Option<(&str, &str)> {
    let i = p.rfind(['\\', '/'])?;
    Some((&p[..i], &p[i + 1..]))
}

fn file_stem(p: &str) -> &str {
    let name = split_last(p).map(|(_, n)| n).unwrap_or(p);
    match name.rfind('.') {
        Some(i) if i > 0 => &name[..i],
        _ => name,
    }
}

fn has_audio_ext(name: &str) -> bool {
    match name.rfind('.') {
        Some(i) => {
            let ext = name[i + 1..].to_ascii_lowercase();
            AUDIO_EXTS.contains(&ext.as_str())
        }
        None => false,
    }
}

/// Normalized path parts that may name the artist: the artist and album dirs, and for
/// "Artist - Title" filenames the part before " - ". The title itself is never included.
fn path_artist_parts(p: &str) -> Vec<String> {
    let parts: Vec<&str> = p.split(['\\', '/']).filter(|s| !s.is_empty()).collect();
    let mut out = Vec::new();
    if parts.len() >= 3 {
        out.push(normalize(parts[parts.len() - 3]));
    }
    if parts.len() >= 2 {
        out.push(normalize(parts[parts.len() - 2]));
    }
    if let Some(f) = parts.last() {
        let stem = file_stem(f);
        let stem = strip_track_no(stem).unwrap_or(stem);
        if let Some(i) = stem.find(" - ") {
            out.push(normalize(&stem[..i]));
        }
    }
    out
}

fn is_cjk(c: char) -> bool {
    matches!(c as u32,
        0x3040..=0x30FF | 0x3400..=0x4DBF | 0x4E00..=0x9FFF | 0xF900..=0xFAFF | 0xAC00..=0xD7AF | 0x20000..=0x2FFFF)
}

/// Does `hay` (normalized artist field / dir name) name the artist `token`?
/// - equal, or its first artist / part before " - " equals the token;
/// - CJK tokens of >= 2 chars: substring (no word boundaries in CJK);
/// - other tokens of >= 4 chars: contained at word boundaries;
/// - shorter tokens: equality only.
pub fn artist_matches(hay: &str, token: &str) -> bool {
    if token.is_empty() || hay.is_empty() {
        return false;
    }
    let before_dash = hay.split(" - ").next().unwrap_or(hay).trim();
    if hay == token || before_dash == token || first_artist_token(hay) == token || first_artist_token(before_dash) == token {
        return true;
    }
    let n = token.chars().count();
    if token.chars().any(is_cjk) {
        return n >= 2 && hay.contains(token);
    }
    if n < 4 {
        return false;
    }
    let word = |c: Option<char>| c.is_some_and(|c| c.is_alphanumeric());
    let mut from = 0;
    while let Some(i) = hay[from..].find(token) {
        let st = from + i;
        let en = st + token.len();
        if !word(hay[..st].chars().next_back()) && !word(hay[en..].chars().next()) {
            return true;
        }
        from = st + hay[st..].chars().next().map_or(1, |c| c.len_utf8());
    }
    false
}

pub struct FsIndex {
    paths: Vec<String>,
    /// Primary key (track number stripped) per path, for prefix matching.
    keys: Vec<String>,
    exact: HashMap<String, Vec<u32>>,
}

impl FsIndex {
    pub fn build(paths: Vec<String>) -> FsIndex {
        let mut keys = Vec::with_capacity(paths.len());
        let mut exact: HashMap<String, Vec<u32>> = HashMap::with_capacity(paths.len() * 2);
        for (i, p) in paths.iter().enumerate() {
            let stem = file_stem(p);
            let stripped = strip_track_no(stem).unwrap_or(stem);
            let mut ks: Vec<String> = vec![fs_key(stripped), fs_key(stem)];
            // "Artist - Title" style names
            if let Some(j) = stripped.rfind(" - ") {
                ks.push(fs_key(&stripped[j + 3..]));
            }
            keys.push(ks[0].clone());
            ks.sort();
            ks.dedup();
            for k in ks.into_iter().filter(|k| !k.is_empty()) {
                exact.entry(k).or_default().push(i as u32);
            }
        }
        FsIndex { paths, keys, exact }
    }

    pub fn len(&self) -> usize {
        self.paths.len()
    }

    /// Rough heap usage (strings + map), for the log.
    pub fn approx_bytes(&self) -> usize {
        let s: usize = self.paths.iter().map(|p| p.capacity() + 24).sum::<usize>()
            + self.keys.iter().map(|k| k.capacity() + 24).sum::<usize>();
        let m: usize = self.exact.iter().map(|(k, v)| k.capacity() + 24 + v.capacity() * 4 + 24 + 16).sum();
        s + m + self.exact.capacity() * 8
    }

    /// Candidate files for a track title: exact stem match, else files whose (truncated)
    /// stem is a prefix of the title (iTunes truncates long filenames).
    /// Also returns whether the candidates are exact (not prefix) matches.
    pub fn lookup(&self, title: &str) -> (Vec<&str>, bool) {
        let t = fs_key(title);
        if t.is_empty() {
            return (vec![], false);
        }
        if let Some(ids) = self.exact.get(&t) {
            return (ids.iter().map(|&i| self.paths[i as usize].as_str()).collect(), true);
        }
        let mut hits: Vec<(usize, u32)> = self
            .keys
            .iter()
            .enumerate()
            .filter(|(_, k)| k.len() < t.len() && k.chars().count() >= MIN_PREFIX_CHARS && t.starts_with(k.as_str()))
            .map(|(i, k)| (k.len(), i as u32))
            .collect();
        hits.sort_by(|a, b| b.0.cmp(&a.0)); // longest stem first
        (hits.into_iter().map(|(_, i)| self.paths[i as usize].as_str()).collect(), false)
    }
}

const WALK_MAX_ENTRIES: usize = 200_000;
const WALK_MAX_TIME: Duration = Duration::from_secs(30);

fn skip_dir(name: &str) -> bool {
    let l = name.to_lowercase();
    name.starts_with('.')
        || name.starts_with('$')
        || l == "system volume information"
        || l == "appdata"
        || l == "windows"
        || l == "programdata"
        || l.starts_with("program files")
        || l.starts_with("onedrive")
}

/// Recursively list audio files under `roots` (junctions / symlinks are not followed).
pub fn walk(roots: &[String]) -> Vec<String> {
    let (v, stopped) = walk_limited(roots, WALK_MAX_ENTRIES, WALK_MAX_TIME);
    if let Some(why) = stopped {
        crate::log(&format!("fs-index: walk stopped early ({why}); {} files indexed", v.len()));
    }
    v
}

/// Walk with a cap on visited entries / time. Returns (files, Some(reason) if stopped early).
pub fn walk_limited(roots: &[String], max_entries: usize, max_time: Duration) -> (Vec<String>, Option<String>) {
    let t0 = Instant::now();
    let mut out = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let mut stack: Vec<(PathBuf, usize)> = roots.iter().map(|r| (PathBuf::from(r), 0)).collect();
    let mut entries = 0usize;
    while let Some((dir, depth)) = stack.pop() {
        if depth == 0 && !seen.insert(dir.clone()) {
            continue;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            entries += 1;
            if entries > max_entries {
                return (out, Some(format!("> {max_entries} entries")));
            }
            if entries % 1024 == 0 && t0.elapsed() > max_time {
                return (out, Some(format!("> {}s", max_time.as_secs())));
            }
            let Ok(ft) = e.file_type() else { continue };
            let name = e.file_name();
            let name = name.to_string_lossy();
            if ft.is_dir() {
                if depth < MAX_DEPTH && !skip_dir(&name) {
                    stack.push((e.path(), depth + 1));
                }
            } else if ft.is_file() && has_audio_ext(&name) {
                out.push(e.path().to_string_lossy().into_owned());
            }
        }
    }
    (out, None)
}

/// Music roots from collection paths: each file's album dir's parent's parent
/// (`...\iTunes Media\Music\<artist>\<album>\file` -> `...\iTunes Media\Music`); the most
/// frequent ones until they cover >= 90% of entries. Network (UNC) roots and bare drive
/// roots are skipped.
pub fn derive_roots<'a>(paths: impl Iterator<Item = &'a str>) -> Vec<String> {
    let mut counts: HashMap<String, (String, usize)> = HashMap::new();
    let mut total = 0usize;
    for p in paths {
        if p.is_empty() {
            continue;
        }
        total += 1;
        let mut cur = p;
        let mut ok = true;
        for _ in 0..3 {
            match split_last(cur) {
                Some((d, _)) if !d.is_empty() => cur = d,
                _ => {
                    ok = false;
                    break;
                }
            }
        }
        // at least two directories below the drive / filesystem root
        if !ok || dirs_below_root(cur) < 2 {
            continue;
        }
        if cur.starts_with("\\\\") || cur.starts_with("//") {
            continue;
        }
        let e = counts.entry(cur.to_lowercase()).or_insert_with(|| (cur.to_string(), 0));
        e.1 += 1;
    }
    let mut v: Vec<(String, usize)> = counts.into_values().collect();
    v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let mut out: Vec<String> = Vec::new();
    let mut cum = 0usize;
    for (root, n) in v {
        if cum * 10 >= total * 9 || out.len() >= MAX_AUTO_ROOTS || n * 100 < total {
            break;
        }
        cum += n;
        out.push(root);
    }
    dedupe_nested(out)
}

fn dirs_below_root(p: &str) -> usize {
    let parts: Vec<&str> = p.split(['\\', '/']).filter(|s| !s.is_empty()).collect();
    match parts.first() {
        Some(f) if f.ends_with(':') => parts.len() - 1,
        _ => parts.len(),
    }
}

/// Drop roots that are inside another root (case-insensitive).
pub fn dedupe_nested(roots: Vec<String>) -> Vec<String> {
    let norm = |s: &str| s.trim_end_matches(['\\', '/']).replace('/', "\\").to_lowercase();
    let n: Vec<String> = roots.iter().map(|r| norm(r)).collect();
    let mut out = Vec::new();
    for (i, r) in roots.iter().enumerate() {
        let inside = n.iter().enumerate().any(|(j, o)| j != i && (n[i].starts_with(&format!("{o}\\")) || (n[i] == *o && j < i)));
        if !inside && !r.trim().is_empty() {
            out.push(r.clone());
        }
    }
    out
}

/// First artist of e.g. "A Feat. B", "A, B", "A & B", "A x B", "A、B" (normalized).
pub fn first_artist_token(artist: &str) -> String {
    let a = normalize(artist);
    let mut end = a.len();
    for sep in [" feat.", " feat ", " featuring ", " ft.", " ft ", ",", "&", " x ", "、", " vs.", " vs "] {
        if let Some(i) = a.find(sep) {
            end = end.min(i);
        }
    }
    a[..end].trim().to_string()
}

/// Tag reads per lookup are capped (cheap, but not free on a slow disk).
const MAX_TAG_READS: usize = 16;

/// Pick files among title candidates. Wrong art is worse than no art (same policy as NML
/// matching), so a candidate is accepted only if an artist dir / album dir /
/// "Artist - " filename part, or its tag artist / album artist, names the first artist
/// (see `artist_matches`). When Traktor sent no artist, only an exact title match with
/// exactly one candidate is accepted. Returns all accepted candidates, best first.
pub fn choose_candidates(cands: &[&str], exact: bool, artist: &str, tag_artists: impl Fn(&str) -> Vec<String>) -> Vec<String> {
    if cands.is_empty() {
        return vec![];
    }
    let mut token = first_artist_token(artist);
    if token.is_empty() {
        // e.g. "&ME", "x ..." where the artist starts with a separator
        token = normalize(artist);
    }
    if token.is_empty() {
        return if exact && cands.len() == 1 { vec![cands[0].to_string()] } else { vec![] };
    }
    let by_path: Vec<String> =
        cands.iter().filter(|c| path_artist_parts(c).iter().any(|p| artist_matches(p, &token))).map(|c| c.to_string()).collect();
    if !by_path.is_empty() {
        return by_path;
    }
    cands
        .iter()
        .take(MAX_TAG_READS)
        .filter(|c| tag_artists(c).iter().any(|t| artist_matches(&normalize(t), &token)))
        .map(|c| c.to_string())
        .collect()
}

/// Tag artist + album artist (tags only; no audio properties, no pictures).
pub fn read_tag_artists(path: &str) -> Vec<String> {
    use lofty::config::ParseOptions;
    use lofty::file::TaggedFileExt;
    use lofty::prelude::{Accessor, ItemKey};
    use lofty::probe::Probe;
    let r = (|| -> lofty::error::Result<lofty::file::TaggedFile> {
        let probe = Probe::open(path)?.options(ParseOptions::new().read_properties(false).read_cover_art(false));
        probe.guess_file_type()?.read()
    })();
    let Ok(tagged) = r else { return vec![] };
    let mut out = Vec::new();
    for tag in tagged.tags() {
        if let Some(a) = tag.artist() {
            out.push(a.into_owned());
        }
        if let Some(a) = tag.get_string(&ItemKey::AlbumArtist) {
            out.push(a.to_string());
        }
    }
    out
}

pub struct RateLimit {
    interval: Duration,
    last: Option<Instant>,
}

impl RateLimit {
    pub fn new(interval: Duration) -> Self {
        RateLimit { interval, last: None }
    }
    /// True (and records `now`) if at least `interval` passed since the last allowed/touched time.
    pub fn allow(&mut self, now: Instant) -> bool {
        if self.last.map_or(true, |l| now.saturating_duration_since(l) >= self.interval) {
            self.last = Some(now);
            true
        } else {
            false
        }
    }
    /// Time left until `allow` would succeed.
    pub fn remaining(&self, now: Instant) -> Duration {
        self.last.map_or(Duration::ZERO, |l| self.interval.saturating_sub(now.saturating_duration_since(l)))
    }
}

/// Background-scanned music folders.
pub struct MusicFiles {
    extra: Vec<String>,
    auto: bool,
    roots: Mutex<Vec<String>>,
    index: RwLock<Option<Arc<FsIndex>>>,
    scanning: AtomicBool,
    /// A rate-limited rescan is scheduled.
    deferred: AtomicBool,
    limiter: Mutex<RateLimit>,
    scans: AtomicUsize,
    notify: Box<dyn Fn() + Send + Sync>,
}

impl MusicFiles {
    pub fn new(extra: Vec<String>, auto: bool, notify: impl Fn() + Send + Sync + 'static) -> Arc<MusicFiles> {
        let extra: Vec<String> = extra.into_iter().filter(|d| !d.trim().is_empty()).collect();
        Arc::new(MusicFiles {
            roots: Mutex::new(dedupe_nested(extra.clone())),
            extra,
            auto,
            index: RwLock::new(None),
            scanning: AtomicBool::new(false),
            deferred: AtomicBool::new(false),
            scans: AtomicUsize::new(0),
            limiter: Mutex::new(RateLimit::new(RESCAN_MIN_INTERVAL)),
            notify: Box::new(notify),
        })
    }

    pub fn roots(&self) -> Vec<String> {
        self.roots.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn index(&self) -> Option<Arc<FsIndex>> {
        self.index.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Update roots from the collection (if auto is on). Starts a scan when they changed
    /// or nothing was scanned yet.
    pub fn set_collection_paths<'a>(self: &Arc<Self>, paths: impl Iterator<Item = &'a str>) {
        let mut roots = self.extra.clone();
        if self.auto {
            roots.extend(derive_roots(paths));
        }
        let roots: Vec<String> = dedupe_nested(roots).into_iter().filter(|r| Path::new(r).is_dir()).collect();
        let changed = {
            let mut cur = self.roots.lock().unwrap_or_else(|e| e.into_inner());
            let changed = *cur != roots;
            *cur = roots.clone();
            changed
        };
        if changed {
            crate::log(&format!("fs-index: roots: {}", if roots.is_empty() { "(none)".into() } else { roots.join(" | ") }));
        }
        if changed || self.index().is_none() {
            self.start_scan("roots");
        }
    }

    /// After a lookup miss: rescan, at most once per RESCAN_MIN_INTERVAL. Within the
    /// interval one rescan is scheduled for when it ends. Returns true if a scan was
    /// started or scheduled.
    pub fn request_rescan(self: &Arc<Self>) -> bool {
        if self.roots().is_empty() || self.scanning.load(Ordering::SeqCst) {
            return false;
        }
        let wait = {
            let mut l = self.limiter.lock().unwrap_or_else(|e| e.into_inner());
            let now = Instant::now();
            if l.allow(now) {
                None
            } else {
                Some(l.remaining(now))
            }
        };
        let Some(wait) = wait else { return self.start_scan("miss") };
        if self.deferred.swap(true, Ordering::SeqCst) {
            return false;
        }
        let me = self.clone();
        let spawned = std::thread::Builder::new().name("fs-index-defer".into()).spawn(move || {
            std::thread::sleep(wait);
            me.limiter.lock().unwrap_or_else(|e| e.into_inner()).allow(Instant::now());
            me.deferred.store(false, Ordering::SeqCst);
            me.start_scan("miss, deferred");
        });
        if spawned.is_err() {
            self.deferred.store(false, Ordering::SeqCst);
            return false;
        }
        true
    }

    /// Completed scans so far.
    pub fn scan_count(&self) -> usize {
        self.scans.load(Ordering::SeqCst)
    }

    #[cfg(test)]
    pub fn set_rescan_interval(&self, d: Duration) {
        *self.limiter.lock().unwrap() = RateLimit::new(d);
    }

    /// Start a background scan unless one is running. Returns true if started.
    pub fn start_scan(self: &Arc<Self>, reason: &'static str) -> bool {
        let roots = self.roots();
        if roots.is_empty() || self.scanning.swap(true, Ordering::SeqCst) {
            return false;
        }
        let me = self.clone();
        let spawned = std::thread::Builder::new().name("fs-index".into()).spawn(move || {
            crate::art::background_thread_mode();
            let t0 = Instant::now();
            let r = std::panic::catch_unwind(|| FsIndex::build(walk(&roots)));
            match r {
                Ok(idx) => {
                    let old = me.index().map(|i| i.len());
                    let n = idx.len();
                    let mb = idx.approx_bytes() as f64 / (1024.0 * 1024.0);
                    *me.index.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(idx));
                    let delta = match old {
                        Some(o) if o != n => format!(" ({:+})", n as i64 - o as i64),
                        _ => String::new(),
                    };
                    if reason != "periodic" || !delta.is_empty() || old.is_none() {
                        crate::log(&format!(
                            "fs-index: {n} files{delta} in {:.1}s (~{mb:.1}MB) [{reason}]",
                            t0.elapsed().as_secs_f32()
                        ));
                    }
                }
                Err(_) => crate::log("fs-index: scan panicked"),
            }
            me.scans.fetch_add(1, Ordering::SeqCst);
            me.scanning.store(false, Ordering::SeqCst);
            (me.notify)();
        });
        if spawned.is_err() {
            self.scanning.store(false, Ordering::SeqCst);
            return false;
        }
        true
    }

    /// Spawn the every-10-minutes rescan thread.
    pub fn start_periodic(self: &Arc<Self>) {
        let me = self.clone();
        std::thread::Builder::new()
            .name("fs-index-timer".into())
            .spawn(move || loop {
                std::thread::sleep(PERIODIC_RESCAN);
                me.start_scan("periodic");
            })
            .ok();
    }

    pub fn lookup(&self, title: &str) -> (Vec<String>, bool) {
        match self.index() {
            Some(i) => {
                let (v, exact) = i.lookup(title);
                (v.into_iter().map(String::from).collect(), exact)
            }
            None => (vec![], false),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    impl FsIndex {
        fn lookup0(&self, t: &str) -> Vec<&str> {
            self.lookup(t).0
        }
    }
    impl MusicFiles {
        fn lookup0(&self, t: &str) -> Vec<String> {
            self.lookup(t).0
        }
    }

    fn tmpdir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("psv-fsindex-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn touch(p: &Path) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, b"x").unwrap();
    }

    #[test]
    fn track_number_stripping() {
        assert_eq!(strip_track_no("05 特別的空間"), Some("特別的空間"));
        assert_eq!(strip_track_no("1-05 Song"), Some("Song"));
        assert_eq!(strip_track_no("05. Song"), Some("Song"));
        assert_eq!(strip_track_no("05 - Song"), Some("Song"));
        assert_eq!(strip_track_no("101 Song"), Some("Song"));
        assert_eq!(strip_track_no("01 99 Problems"), Some("99 Problems"));
        assert_eq!(strip_track_no("Song"), None);
        assert_eq!(strip_track_no("2024"), None);
        assert_eq!(strip_track_no("1234 Song"), None);
        assert_eq!(strip_track_no("05Song"), None);
        assert_eq!(fs_key("Ｗｈａｔ？ "), "what_");
        assert_eq!(fs_key("Mr. A: B..."), "mr. a_ b");
    }

    #[test]
    fn lookup_exact_prefix_and_artist_style() {
        let idx = FsIndex::build(vec![
            r"C:\M\鐘奕安 - Andy Maker\一體多面\05 特別的空間.mp3".into(),
            r"C:\M\Artist\Album\1-03 What_.m4a".into(),
            // iTunes-truncated name
            r"C:\M\Artist\Album\07 A Very Long Song Title That Got Tr.mp3".into(),
            r"C:\M\Artist\Album\08 Short.mp3".into(),
            r"C:\Downloads\Some DJ - Night Drive.flac".into(),
            r"C:\M\X\Y\01 99 Problems.mp3".into(),
        ]);
        assert_eq!(idx.lookup0("特別的空間").len(), 1);
        assert_eq!(idx.lookup0("What?").len(), 1);
        assert_eq!(idx.lookup0("a very long song title that got truncated (extended mix)").len(), 1);
        // short stems (< 8 chars) never prefix-match
        assert!(idx.lookup0("Short Story Long").is_empty());
        assert_eq!(idx.lookup0("Night Drive").len(), 1);
        assert_eq!(idx.lookup0("99 Problems").len(), 1);
        assert!(idx.lookup0("").is_empty());
        assert!(idx.approx_bytes() > 0);
    }

    #[test]
    fn artist_tokens_and_scoring() {
        assert_eq!(first_artist_token("鐘奕安 Feat. 陳嫻靜"), "鐘奕安");
        assert_eq!(first_artist_token("A ft. B"), "a");
        assert_eq!(first_artist_token("Foo, Bar & Baz"), "foo");
        assert_eq!(first_artist_token("Foo x Bar"), "foo");
        assert_eq!(first_artist_token("甲、乙"), "甲");
        assert_eq!(first_artist_token("Plain"), "plain");

        let none = |_: &str| -> Vec<String> { vec![] };
        let pick = |c: &[&str], exact: bool, artist: &str, tags: &dyn Fn(&str) -> Vec<String>| choose_candidates(c, exact, artist, tags);

        let c = [r"C:\M\Other\Album\05 Intro.mp3", r"C:\M\鐘奕安 - Andy Maker\一體多面\05 Intro.mp3"];
        // CJK artist in the artist dir ("鐘奕安 - Andy Maker"); variant char in the feat. part doesn't matter
        assert_eq!(pick(&c, true, "鐘奕安 Feat. 陳嫻靜", &none), vec![c[1].to_string()]);
        // artist only in tags
        let c2 = [r"C:\M\Compilations\Hits\01 Intro.mp3", r"C:\M\Compilations\Other\02 Intro.mp3"];
        let tags = |p: &str| -> Vec<String> {
            if p.contains("Other") {
                vec!["Bar feat. Foo".into(), "Barbara".into()]
            } else {
                vec!["Baz".into()]
            }
        };
        assert_eq!(pick(&c2, true, "BAR & Someone", &tags), vec![c2[1].to_string()]);
        assert_eq!(pick(&c2, false, "BAR & Someone", &tags), vec![c2[1].to_string()]);
        // no artist match -> refuse, even for a single candidate or the same album dir
        assert!(pick(&c2, true, "Nobody", &tags).is_empty());
        let c3 = [r"C:\M\A\B\01 Intro.mp3", r"C:\M\A\B\01 Intro.m4a"];
        assert!(pick(&c3, true, "Nobody", &none).is_empty());
        assert!(pick(&c3[..1], true, "Nobody", &none).is_empty());
        // no artist from Traktor: only an exact, unique title match
        assert_eq!(pick(&c3[..1], true, "", &none), vec![c3[0].to_string()]);
        assert!(pick(&c3[..1], false, "", &none).is_empty());
        assert!(pick(&c3, true, "", &none).is_empty());
        // all artist-matched candidates are returned (load_art tries them in order)
        let c3b = [r"C:\M\Nobody\B\01 Intro.wav", r"C:\M\Nobody\B\01 Intro.mp3"];
        assert_eq!(pick(&c3b, true, "Nobody", &none).len(), 2);
        // "music" in the root path must not count as an artist match
        let c4 = [r"C:\Users\k\Music\A\B\01 Intro.mp3", r"C:\Users\k\Music\C\D\01 Intro.mp3"];
        assert!(pick(&c4, true, "Music", &none).is_empty());
        // short tokens: equality only
        let c5 = [r"C:\M\Abc\Album\01 Intro.mp3", r"C:\M\A\Album\01 Intro.mp3"];
        assert_eq!(pick(&c5, true, "A", &none), vec![c5[1].to_string()]);
        assert!(pick(&c5[..1], true, "A", &none).is_empty());
        // the title / filename itself never counts as an artist match
        let c6 = [r"C:\M\Various\Hits\01 Love Song.mp3"];
        assert!(pick(&c6, true, "Love", &none).is_empty());
        assert!(pick(&c6, true, "Love Song", &none).is_empty());
        // ... but the "Artist - " part of an "Artist - Title" filename does
        let c7 = [r"C:\Downloads\DJ\Mixes\Some DJ - Night Drive.flac"];
        assert_eq!(pick(&c7, true, "Some DJ", &none).len(), 1);
        // artist starting with a separator: use the whole artist
        let c8 = [r"C:\M\&ME\Album\01 Intro.mp3"];
        assert_eq!(pick(&c8, true, "&ME", &none).len(), 1);
    }

    #[test]
    fn artist_match_rules() {
        assert!(artist_matches("鐘奕安 - andy maker", "鐘奕安"));
        assert!(artist_matches("鐘奕安 feat. 陳嫺靜", "鐘奕安"));
        assert!(!artist_matches("鐘", "鐘奕安"));
        assert!(artist_matches("the beatles", "beatles"));
        assert!(!artist_matches("beatlesque", "beatles"));
        assert!(artist_matches("daft punk", "daft punk"));
        assert!(artist_matches("abc feat. x", "abc"));
        assert!(artist_matches("abc - live", "abc"));
        assert!(!artist_matches("abc def", "abc"));
        assert!(!artist_matches("barbara", "bar"));
        assert!(!artist_matches("", "x"));
    }

    #[test]
    fn roots_from_collection() {
        let mut paths: Vec<String> = (0..95).map(|i| format!(r"C:\Users\k\Music\iTunes\iTunes Media\Music\A{i}\B\{i}.mp3")).collect();
        paths.extend((0..4).map(|i| format!(r"D:\DJ\x\y\{i}.mp3"))); // D:\DJ: only 1 level below the drive
        paths.extend((0..4).map(|i| format!(r"C:\Users\a\b\{i}.mp3"))); // C:\Users: same
        paths.push(r"E:\a.mp3".into());
        paths.push(r"\\nas\share\a\b\c.mp3".into());
        let r = derive_roots(paths.iter().map(|s| s.as_str()));
        assert_eq!(r, vec![r"C:\Users\k\Music\iTunes\iTunes Media\Music".to_string()]);
        assert_eq!(
            dedupe_nested(vec![r"C:\M".into(), r"C:\M\Sub".into(), r"c:\m\".into(), r"D:\X".into()]),
            vec![r"C:\M".to_string(), r"D:\X".to_string()]
        );
    }

    #[test]
    fn walk_and_rescan_rate_limit() {
        let d = tmpdir("walk");
        touch(&d.join("Artist/Album/05 Song One.mp3"));
        touch(&d.join("Artist/Album/cover.jpg"));
        touch(&d.join("Artist/Album2/1-02 Song Two.FLAC"));
        touch(&d.join(".hidden/01 Hidden.mp3"));
        touch(&d.join("AppData/Local/x/01 Cache.mp3"));
        touch(&d.join("OneDrive - Corp/01 Synced.mp3"));
        touch(&d.join("Program Files (x86)/App/01 Sound.wav"));
        let root = d.to_string_lossy().to_string();
        let mut files = walk(&[root.clone()]);
        files.sort();
        assert_eq!(files.len(), 2, "{files:?}");
        // cap on visited entries
        let (few, stopped) = walk_limited(&[root.clone()], 3, Duration::from_secs(30));
        assert!(stopped.is_some() && few.len() <= 3);
        let (_, stopped) = walk_limited(&[root.clone()], 1000, Duration::from_secs(30));
        assert!(stopped.is_none());

        let (tx, rx) = mpsc::channel::<()>();
        let tx = Mutex::new(tx);
        let m = MusicFiles::new(vec![root.clone()], true, move || {
            let _ = tx.lock().unwrap().send(());
        });
        // no collection paths: config roots only
        m.set_collection_paths(std::iter::empty());
        rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(m.lookup0("song one").len(), 1);
        assert!(m.lookup0("Song Three").is_empty());

        // a file added later is found only after a rescan
        m.set_rescan_interval(Duration::from_millis(400));
        touch(&d.join("Artist/Album/06 Song Three.mp3"));
        assert!(m.request_rescan());
        rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_eq!(m.lookup0("Song Three").len(), 1);
        assert_eq!(m.scan_count(), 2);
        // a burst of misses within the interval -> exactly one more (deferred) scan
        let r: Vec<bool> = (0..5).map(|_| m.request_rescan()).collect();
        assert_eq!(r, [true, false, false, false, false]);
        rx.recv_timeout(Duration::from_secs(10)).unwrap();
        std::thread::sleep(Duration::from_millis(900));
        assert_eq!(m.scan_count(), 3);
        assert!(rx.try_recv().is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn rate_limit_unit() {
        let mut r = RateLimit::new(Duration::from_secs(60));
        let t = Instant::now();
        assert!(r.allow(t));
        assert!(!r.allow(t + Duration::from_secs(59)));
        assert!(r.allow(t + Duration::from_secs(60)));
        assert_eq!(r.remaining(t + Duration::from_secs(70)), Duration::from_secs(50));
        assert!(!r.allow(t + Duration::from_secs(119)));
        assert!(r.allow(t + Duration::from_secs(120)));
    }
}
