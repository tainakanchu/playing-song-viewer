//! Traktor collection.nml index: streaming parse, normalized lookup, mtime reload.

use quick_xml::events::{BytesStart, Event};
use quick_xml::Reader;
use std::collections::HashMap;
use std::io::BufRead;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Instant, SystemTime};
use unicode_normalization::UnicodeNormalization;

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Entry {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub genre: String,
    pub bpm: Option<f64>,
    /// Full Windows path (empty if VOLUME/FILE missing).
    pub path: String,
}

/// VOLUME + DIR ("/:" -> "\") + FILE. Returns empty string if volume or file is empty.
pub fn build_path(volume: &str, dir: &str, file: &str) -> String {
    if volume.trim().is_empty() || file.is_empty() {
        return String::new();
    }
    let mut d = dir.replace("/:", "\\");
    if !d.starts_with('\\') {
        d.insert(0, '\\');
    }
    if !d.ends_with('\\') {
        d.push('\\');
    }
    format!("{volume}{d}{file}")
}

/// NFKC + lowercase + collapse whitespace + trim.
pub fn normalize(s: &str) -> String {
    let n: String = s.nfkc().collect::<String>().to_lowercase();
    n.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn attrs(e: &BytesStart, reader_dec: quick_xml::encoding::Decoder, wanted: &[&[u8]]) -> Vec<String> {
    let mut out = vec![String::new(); wanted.len()];
    for a in e.attributes().with_checks(false).flatten() {
        if let Some(i) = wanted.iter().position(|w| *w == a.key.as_ref()) {
            out[i] = match a.decode_and_unescape_value(reader_dec) {
                Ok(v) => v.into_owned(),
                Err(_) => String::from_utf8_lossy(&a.value).into_owned(),
            };
        }
    }
    out
}

/// Parse all <ENTRY> elements inside <COLLECTION>.
pub fn parse_nml<R: BufRead>(r: R) -> Result<Vec<Entry>, String> {
    let mut reader = Reader::from_reader(r);
    reader.config_mut().trim_text(true);
    reader.config_mut().check_end_names = false;
    let mut buf = Vec::with_capacity(4096);
    let mut entries = Vec::new();
    let mut in_collection = false;
    let mut cur: Option<Entry> = None;
    loop {
        let ev = match reader.read_event_into(&mut buf) {
            Ok(e) => e,
            Err(e) => {
                // try to keep going on malformed bits
                if entries.is_empty() && reader.buffer_position() < 1024 {
                    return Err(format!("xml error: {e}"));
                }
                crate::log(&format!("nml: xml error at {}: {e} (continuing)", reader.buffer_position()));
                buf.clear();
                continue;
            }
        };
        let dec = reader.decoder();
        match ev {
            Event::Eof => break,
            Event::Start(ref e) | Event::Empty(ref e) => {
                let is_empty = matches!(ev, Event::Empty(_));
                match e.name().as_ref() {
                    b"COLLECTION" => in_collection = !is_empty,
                    b"PLAYLISTS" | b"SETS" | b"INDEXING" => in_collection = false,
                    b"ENTRY" if in_collection => {
                        let v = attrs(e, dec, &[b"TITLE", b"ARTIST"]);
                        let ent = Entry { title: v[0].clone(), artist: v[1].clone(), ..Default::default() };
                        if is_empty {
                            entries.push(ent);
                        } else {
                            cur = Some(ent);
                        }
                    }
                    b"LOCATION" => {
                        if let Some(c) = cur.as_mut() {
                            let v = attrs(e, dec, &[b"VOLUME", b"DIR", b"FILE"]);
                            c.path = build_path(&v[0], &v[1], &v[2]);
                        }
                    }
                    b"ALBUM" => {
                        if let Some(c) = cur.as_mut() {
                            c.album = attrs(e, dec, &[b"TITLE"]).remove(0);
                        }
                    }
                    b"INFO" => {
                        if let Some(c) = cur.as_mut() {
                            c.genre = attrs(e, dec, &[b"GENRE"]).remove(0);
                        }
                    }
                    b"TEMPO" => {
                        if let Some(c) = cur.as_mut() {
                            c.bpm = attrs(e, dec, &[b"BPM"])[0].trim().parse::<f64>().ok().filter(|b| *b > 0.0);
                        }
                    }
                    _ => {}
                }
            }
            Event::End(ref e) => match e.name().as_ref() {
                b"ENTRY" => {
                    if let Some(c) = cur.take() {
                        entries.push(c);
                    }
                }
                b"COLLECTION" => in_collection = false,
                _ => {}
            },
            _ => {}
        }
        buf.clear();
    }
    Ok(entries)
}

pub struct Index {
    pub entries: Vec<Entry>,
    norm: Vec<(String, String)>,
    exact: HashMap<(String, String), Vec<u32>>,
    by_title: HashMap<String, Vec<u32>>,
}

impl Index {
    pub fn new(entries: Vec<Entry>) -> Index {
        let mut norm = Vec::with_capacity(entries.len());
        let mut exact: HashMap<(String, String), Vec<u32>> = HashMap::new();
        let mut by_title: HashMap<String, Vec<u32>> = HashMap::new();
        for (i, e) in entries.iter().enumerate() {
            let t = normalize(&e.title);
            let a = normalize(&e.artist);
            exact.entry((t.clone(), a.clone())).or_default().push(i as u32);
            by_title.entry(t.clone()).or_default().push(i as u32);
            norm.push((t, a));
        }
        Index { entries, norm, exact, by_title }
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns matching entries (several when the collection has duplicates,
    /// e.g. the same track on two volumes). Best candidates first.
    pub fn lookup(&self, title: &str, artist: &str) -> Vec<&Entry> {
        let t = normalize(title);
        let a = normalize(artist);
        if t.is_empty() {
            return vec![];
        }
        let pick = |ids: &[u32]| ids.iter().map(|&i| &self.entries[i as usize]).collect::<Vec<_>>();
        // 1. exact title + artist
        if let Some(ids) = self.exact.get(&(t.clone(), a.clone())) {
            return pick(ids);
        }
        // 2. title only, if unique (or all candidates share the same artist)
        if let Some(ids) = self.by_title.get(&t) {
            let first_artist = &self.norm[ids[0] as usize].1;
            let same = ids.iter().all(|&i| &self.norm[i as usize].1 == first_artist);
            let artist_ok = a.is_empty() || first_artist.contains(&a) || a.contains(first_artist.as_str());
            if same && (artist_ok || ids.len() == 1) {
                return pick(ids);
            }
            // several titles: prefer the ones whose artist contains/is contained in ours
            if !a.is_empty() {
                let f: Vec<u32> = ids
                    .iter()
                    .copied()
                    .filter(|&i| {
                        let ea = &self.norm[i as usize].1;
                        !ea.is_empty() && (ea.contains(&a) || a.contains(ea.as_str()))
                    })
                    .collect();
                if !f.is_empty() {
                    return pick(&f);
                }
            }
            // exact title exists but is ambiguous: better no art than wrong art
            return vec![];
        }
        // 3. prefix / contains fallback with artist contains
        if t.chars().count() < 3 {
            return vec![];
        }
        // stage 3 needs an artist, and containment only counts for >= 3 chars
        if a.is_empty() {
            return vec![];
        }
        let contains3 = |hay: &str, needle: &str| needle.chars().count() >= 3 && hay.contains(needle);
        let artist_match = |ea: &str| !ea.is_empty() && (ea == a || contains3(ea, &a) || contains3(&a, ea));
        let mut best: Option<(u8, usize, u32)> = None; // (rank, len diff, idx)
        for (i, (et, ea)) in self.norm.iter().enumerate() {
            if !artist_match(ea) || et.is_empty() {
                continue;
            }
            let rank = if et.starts_with(&t) || (et.chars().count() >= 3 && t.starts_with(et.as_str())) {
                0
            } else if contains3(et, &t) {
                1
            } else {
                continue;
            };
            let diff = et.len().abs_diff(t.len());
            if best.map_or(true, |(r, d, _)| (rank, diff) < (r, d)) {
                best = Some((rank, diff, i as u32));
            }
        }
        match best {
            Some((_, _, i)) => vec![&self.entries[i as usize]],
            None => vec![],
        }
    }
}

/// Pick the highest "Traktor x.y.z" folder that contains collection.nml.
pub fn detect_collection() -> Option<PathBuf> {
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))?;
    let home = PathBuf::from(home);
    let roots = [
        home.join("Documents").join("Native Instruments"),
        home.join("OneDrive").join("Documents").join("Native Instruments"),
        home.join("OneDrive").join("ドキュメント").join("Native Instruments"),
    ];
    let mut best: Option<(Vec<u32>, PathBuf)> = None;
    for root in roots {
        let Ok(rd) = std::fs::read_dir(&root) else { continue };
        for d in rd.flatten() {
            let name = d.file_name().to_string_lossy().to_string();
            let Some(ver) = name.strip_prefix("Traktor ") else { continue };
            let v = parse_version(ver);
            let nml = d.path().join("collection.nml");
            if v.is_empty() || !nml.is_file() {
                continue;
            }
            if best.as_ref().map_or(true, |(bv, _)| &v > bv) {
                best = Some((v, nml));
            }
        }
    }
    best.map(|(_, p)| p)
}

pub fn parse_version(s: &str) -> Vec<u32> {
    let parts: Vec<Option<u32>> = s.trim().split('.').map(|p| p.parse().ok()).collect();
    if parts.iter().any(|p| p.is_none()) {
        return vec![];
    }
    parts.into_iter().flatten().collect()
}

/// Background-loaded, mtime-reloading collection.
pub struct Collection {
    pub path: Option<PathBuf>,
    index: RwLock<Option<Arc<Index>>>,
    loaded_mtime: Mutex<Option<SystemTime>>,
    loading: AtomicBool,
}

impl Collection {
    pub fn new(path: Option<PathBuf>) -> Arc<Collection> {
        Arc::new(Collection {
            path,
            index: RwLock::new(None),
            loaded_mtime: Mutex::new(None),
            loading: AtomicBool::new(false),
        })
    }

    pub fn index(&self) -> Option<Arc<Index>> {
        self.index.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn mtime(p: &Path) -> Option<SystemTime> {
        std::fs::metadata(p).and_then(|m| m.modified()).ok()
    }

    /// Start a background (re)load. `on_done` is called with the entry count (or error).
    pub fn start_load(self: &Arc<Self>, on_done: impl FnOnce(Result<usize, String>) + Send + 'static) {
        let Some(path) = self.path.clone() else {
            on_done(Err("collection.nml not found".into()));
            return;
        };
        if self.loading.swap(true, Ordering::SeqCst) {
            return;
        }
        let me = self.clone();
        std::thread::Builder::new()
            .name("nml-load".into())
            .spawn(move || {
                let t0 = Instant::now();
                let mtime = Self::mtime(&path);
                let res = std::fs::File::open(&path)
                    .map_err(|e| format!("open {}: {e}", path.display()))
                    .and_then(|f| parse_nml(std::io::BufReader::with_capacity(256 * 1024, f)));
                let old_len = me.index().map(|i| i.len()).unwrap_or(0);
                let res = res.and_then(|entries| {
                    // Traktor may be mid-write: a much smaller result is suspicious; keep the old index
                    if old_len > 0 && entries.len() * 10 < old_len * 9 {
                        return Err(format!("reload gave {} entries (< 90% of {old_len}); keeping old index", entries.len()));
                    }
                    let idx = Index::new(entries);
                    let n = idx.len();
                    *me.index.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(idx));
                    crate::log(&format!("collection: {n} tracks indexed in {:.1}s", t0.elapsed().as_secs_f32()));
                    Ok(n)
                });
                if let Err(e) = &res {
                    if old_len > 0 {
                        crate::log(&format!("collection: reload failed: {e} (old index kept)"));
                    }
                }
                // always remember mtime so we don't retry in a tight loop
                *me.loaded_mtime.lock().unwrap_or_else(|e| e.into_inner()) = mtime;
                me.loading.store(false, Ordering::SeqCst);
                on_done(res);
            })
            .ok();
    }

    /// True if the file's mtime differs from the loaded one (and no load running).
    pub fn needs_reload(&self) -> bool {
        let Some(p) = &self.path else { return false };
        if self.loading.load(Ordering::SeqCst) {
            return false;
        }
        let cur = Self::mtime(p);
        let loaded = *self.loaded_mtime.lock().unwrap_or_else(|e| e.into_inner());
        cur.is_some() && cur != loaded
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="no" ?>
<NML VERSION="20"><HEAD COMPANY="www.native-instruments.com" PROGRAM="Traktor Pro 4"></HEAD>
<COLLECTION ENTRIES="4"><ENTRY TITLE="霧と砂" ARTIST="鎌野愛"><LOCATION DIR="/:Users/:kanch/:Music/:iTunes/:iTunes Media/:Music/:鎌野愛/:HUMAN/:" FILE="01 霧と砂.mp3" VOLUME="C:" VOLUMEID="x"></LOCATION>
<ALBUM TRACK="1" TITLE="HUMAN"></ALBUM>
<INFO BITRATE="320000" GENRE="J-Pop &amp; Folk" PLAYTIME="230"></INFO>
<TEMPO BPM="140.000000" BPM_QUALITY="100.000000"></TEMPO>
</ENTRY>
<ENTRY TITLE="Rock &amp; Roll &quot;Live&quot;" ARTIST="Ｂａｎｄ　Ｎａｍｅ"><LOCATION DIR="/:Music/:" FILE="a.mp3" VOLUME="C:"></LOCATION>
</ENTRY>
<ENTRY TITLE="No Volume" ARTIST="X"><LOCATION DIR="/:Music/:" FILE="b.mp3" VOLUME=""></LOCATION>
</ENTRY>
<ENTRY TITLE="Intro" ARTIST="Alpha"><LOCATION DIR="/:a/:" FILE="i1.mp3" VOLUME="C:"></LOCATION></ENTRY>
<ENTRY TITLE="Intro" ARTIST="Beta"><LOCATION DIR="/:b/:" FILE="i2.mp3" VOLUME="C:"></LOCATION></ENTRY>
<ENTRY TITLE="Long Song Title (Extended Mix)" ARTIST="DJ Foo feat. Bar"><LOCATION DIR="/:c/:" FILE="l.mp3" VOLUME="C:"></LOCATION></ENTRY>
</COLLECTION>
<PLAYLISTS><NODE TYPE="FOLDER" NAME="$ROOT"><SUBNODES COUNT="1"><NODE TYPE="PLAYLIST" NAME="p"><PLAYLIST ENTRIES="1" TYPE="LIST"><ENTRY><PRIMARYKEY TYPE="TRACK" KEY="C:/:x/:a.mp3"></PRIMARYKEY>
</ENTRY></PLAYLIST></NODE></SUBNODES></NODE></PLAYLISTS>
</NML>"#;

    fn idx() -> Index {
        Index::new(parse_nml(SAMPLE.as_bytes()).unwrap())
    }

    #[test]
    fn parse_entries_and_paths() {
        let e = parse_nml(SAMPLE.as_bytes()).unwrap();
        assert_eq!(e.len(), 6, "playlist ENTRY must be ignored");
        assert_eq!(e[0].path, r"C:\Users\kanch\Music\iTunes\iTunes Media\Music\鎌野愛\HUMAN\01 霧と砂.mp3");
        assert_eq!(e[0].album, "HUMAN");
        assert_eq!(e[0].genre, "J-Pop & Folk");
        assert_eq!(e[0].bpm, Some(140.0));
        assert_eq!(e[1].title, "Rock & Roll \"Live\"");
        assert_eq!(e[2].path, "", "empty VOLUME -> no path");
    }

    #[test]
    fn build_path_variants() {
        assert_eq!(build_path("G:", "/:マイドライブ/:a/:", "x.mp3"), r"G:\マイドライブ\a\x.mp3");
        assert_eq!(build_path("C:", "/:", "x.mp3"), r"C:\x.mp3");
        assert_eq!(build_path("", "/:a/:", "x.mp3"), "");
    }

    #[test]
    fn normalize_works() {
        assert_eq!(normalize("  Ｂａｎｄ　Ｎａｍｅ "), "band name");
        assert_eq!(normalize("ﾃｽﾄ"), "テスト");
    }

    #[test]
    fn matching() {
        let i = idx();
        assert_eq!(i.lookup("霧と砂", "鎌野愛")[0].album, "HUMAN");
        // NFKC / case / whitespace
        assert_eq!(i.lookup("ROCK & roll \"live\"", "band name").len(), 1);
        // title only, unique, artist missing
        assert_eq!(i.lookup("霧と砂", "")[0].album, "HUMAN");
        // title ambiguous -> artist disambiguates
        assert!(i.lookup("Intro", "Beta")[0].path.ends_with("i2.mp3"));
        assert!(i.lookup("Intro", "beta (jp)")[0].path.ends_with("i2.mp3"));
        // ambiguous without artist -> nothing
        assert!(i.lookup("Intro", "").is_empty());
        // prefix fallback (Traktor may truncate / drop mix name)
        assert!(i.lookup("Long Song Title", "DJ Foo")[0].path.ends_with("l.mp3"));
        // contains fallback
        assert!(i.lookup("Song Title (Extended", "foo")[0].path.ends_with("l.mp3"));
        // stage 3 requires an artist
        assert!(i.lookup("Long Song Title", "").is_empty());
        // short (<3 char) artist containment doesn't count in stage 3
        assert!(i.lookup("Long Song Title", "dj").is_empty());
        // artist mismatch -> nothing
        assert!(i.lookup("Long Song Title", "Someone Else").is_empty());
        assert!(i.lookup("", "x").is_empty());
    }

    #[test]
    fn versions() {
        let mut v = ["3.5.3", "3.10.1", "4.1.0", "4.4.1", "4.5.0"].map(parse_version).to_vec();
        v.sort();
        assert_eq!(v.last().unwrap(), &vec![4, 5, 0]);
        assert!(parse_version("4.x").is_empty());
    }

    #[test]
    #[ignore]
    fn real_collection() {
        let p = std::env::var("PSV_NML")
            .unwrap_or("/mnt/c/Users/kanch/Documents/Native Instruments/Traktor 4.5.0/collection.nml".into());
        let t0 = Instant::now();
        let e = parse_nml(std::io::BufReader::new(std::fs::File::open(&p).unwrap())).unwrap();
        let i = Index::new(e);
        println!("{} entries in {:?}", i.len(), t0.elapsed());
        assert!(i.len() > 30000);
        let no_path = i.entries.iter().filter(|e| e.path.is_empty()).count();
        println!("no path: {no_path}; sample: {:?}", &i.entries[5]);
        let h = i.lookup("霧と砂", "鎌野愛");
        println!("{h:?}");
        assert!(!h.is_empty());
    }
}
