//! Fake Icecast server: accepts SOURCE/PUT streams, extracts Ogg comments,
//! handles /admin/metadata updinfo and /status-json.xsl.

use crate::httpreq::{read_head, Request};
use crate::hub::Hub;
use crate::ogg::{OggParser, TrackInfo};
use crate::pipeline::Msg;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::Duration;

pub fn bind(addr: &str) -> std::io::Result<TcpListener> {
    TcpListener::bind(addr)
}

pub fn serve(listener: TcpListener, tx: Sender<Msg>, hub: Arc<Hub>) {
    for conn in listener.incoming() {
        let Ok(stream) = conn else { continue };
        let (tx, hub) = (tx.clone(), hub.clone());
        let _ = std::thread::Builder::new().name("icecast-conn".into()).spawn(move || {
            let peer = stream.peer_addr().map(|a| a.to_string()).unwrap_or_default();
            if let Err(e) = handle(stream, &peer, tx, hub) {
                crate::log(&format!("icecast: {peer}: {e}"));
            }
        });
    }
}

fn handle(stream: TcpStream, peer: &str, tx: Sender<Msg>, hub: Arc<Hub>) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(30)))?;
    let mut w = stream.try_clone()?;
    let mut r = BufReader::with_capacity(64 * 1024, stream);
    let Some(req) = read_head(&mut r)? else { return Ok(()) };
    match req.method.as_str() {
        "SOURCE" | "PUT" => source(req, r, w, peer, tx),
        "GET" | "HEAD" => {
            match req.path.as_str() {
                "/admin/metadata" | "/admin/metadata.xsl" => {
                    if req.query_param("mode").as_deref() == Some("updinfo") {
                        let song = req.query_param("song").unwrap_or_default();
                        let mut info = TrackInfo::from_song(&song);
                        if let Some(t) = req.query_param("title") {
                            info.title = t;
                        }
                        if let Some(a) = req.query_param("artist") {
                            info.artist = a;
                        }
                        let _ = tx.send(Msg::Track(info, "updinfo"));
                    }
                    let body = "<?xml version=\"1.0\"?>\n<iceresponse><message>Metadata update successful</message><return>1</return></iceresponse>\n";
                    write!(w, "HTTP/1.0 200 OK\r\nServer: Icecast 2.4.4\r\nContent-Type: text/xml\r\nContent-Length: {}\r\n\r\n{body}", body.len())?;
                }
                "/status-json.xsl" => {
                    let s = hub.snapshot();
                    let m = &s.meta;
                    let title = if m.artist.is_empty() { m.title.clone() } else { format!("{} - {}", m.artist, m.title) };
                    let body = serde_json::json!({
                        "icestats": {
                            "admin": "icemaster@localhost",
                            "host": "localhost",
                            "location": "psv-agent",
                            "server_id": "Icecast 2.4.4 (psv-agent)",
                            "source": {
                                "listenurl": "http://localhost:8000/",
                                "server_type": "application/ogg",
                                "title": title,
                                "artist": m.artist,
                                "album": m.album,
                                "genre": m.genre,
                                "bpm": m.bpm,
                                "seq": s.seq,
                                "has_art": s.art.is_some(),
                            }
                        }
                    })
                    .to_string();
                    write!(w, "HTTP/1.0 200 OK\r\nServer: Icecast 2.4.4\r\nContent-Type: application/json; charset=utf-8\r\nAccess-Control-Allow-Origin: *\r\nContent-Length: {}\r\n\r\n{body}", body.len())?;
                }
                _ => {
                    let body = "psv-agent fake icecast\n";
                    write!(w, "HTTP/1.0 404 Not Found\r\nServer: Icecast 2.4.4\r\nContent-Type: text/plain\r\nContent-Length: {}\r\n\r\n{body}", body.len())?;
                }
            }
            w.flush()
        }
        _ => {
            write!(w, "HTTP/1.0 405 Method Not Allowed\r\nServer: Icecast 2.4.4\r\nContent-Length: 0\r\n\r\n")?;
            w.flush()
        }
    }
}

fn source(req: Request, r: BufReader<TcpStream>, mut w: TcpStream, peer: &str, tx: Sender<Msg>) -> std::io::Result<()> {
    let ua = req.header("user-agent").unwrap_or("-").to_string();
    let ct = req.header("content-type").unwrap_or("-").to_string();
    let chunked = req.header("transfer-encoding").map_or(false, |v| v.to_ascii_lowercase().contains("chunked"));
    if req.header("expect").map_or(false, |v| v.eq_ignore_ascii_case("100-continue")) {
        w.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
    }
    w.write_all(b"HTTP/1.0 200 OK\r\nServer: Icecast 2.4.4\r\n\r\n")?;
    w.flush()?;
    crate::log(&format!("icecast: source connected from {peer} ({} {} ua={ua} type={ct}{})", req.method, req.path, if chunked { " chunked" } else { "" }));
    // Traktor streams continuously; allow long gaps anyway.
    r.get_ref().set_read_timeout(Some(Duration::from_secs(300)))?;
    let mut parser = OggParser::new();
    let mut buf = vec![0u8; 16 * 1024];
    let mut body: Box<dyn Read> = if chunked { Box::new(Chunked { r, left: 0, done: false }) } else { Box::new(r) };
    let mut idle_timeouts = 0u32;
    let res = loop {
        let n = match body.read(&mut buf) {
            Ok(0) => break Ok(()),
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) if matches!(e.kind(), std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock) => {
                // source paused; keep waiting (up to ~20 min of silence)
                idle_timeouts += 1;
                crate::log(&format!("icecast: source {peer} idle ({} min)", idle_timeouts * 5));
                if idle_timeouts >= 4 {
                    break Err(e);
                }
                continue;
            }
            Err(e) => break Err(e),
        };
        idle_timeouts = 0;
        for tags in parser.push(&buf[..n]) {
            let info = TrackInfo::from_tags(&tags);
            let _ = tx.send(Msg::Track(info, "ogg"));
        }
    };
    crate::log(&format!(
        "icecast: source {peer} disconnected ({} KB, {} pages, {} crc errors){}",
        parser.bytes / 1024,
        parser.pages,
        parser.crc_errors,
        res.as_ref().err().map(|e| format!(": {e}")).unwrap_or_default()
    ));
    Ok(())
}

/// Minimal HTTP chunked transfer decoder.
struct Chunked<R: BufRead> {
    r: R,
    left: usize,
    done: bool,
}

impl<R: BufRead> Read for Chunked<R> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        if self.done {
            return Ok(0);
        }
        while self.left == 0 {
            let mut line = String::new();
            if self.r.read_line(&mut line)? == 0 {
                self.done = true;
                return Ok(0);
            }
            let l = line.trim();
            if l.is_empty() {
                continue; // CRLF after previous chunk
            }
            let size = usize::from_str_radix(l.split(';').next().unwrap_or("").trim(), 16)
                .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidData, "bad chunk size"))?;
            if size == 0 {
                self.done = true;
                return Ok(0);
            }
            self.left = size;
        }
        let n = out.len().min(self.left);
        let n = self.r.read(&mut out[..n])?;
        if n == 0 {
            self.done = true;
        }
        self.left -= n;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chunked_decode() {
        let raw = b"4\r\nOggS\r\n3;ext\r\nabc\r\n0\r\n\r\n";
        let mut c = Chunked { r: BufReader::new(&raw[..]), left: 0, done: false };
        let mut s = Vec::new();
        c.read_to_end(&mut s).unwrap();
        assert_eq!(s, b"OggSabc");
    }

    #[test]
    fn end_to_end_source_and_updinfo() {
        use std::sync::mpsc::channel;
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let (tx, rx) = channel();
        let hub = Hub::new();
        std::thread::spawn(move || serve(l, tx, hub));
        let data = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/data/chained.ogg")).unwrap();
        let mut s = TcpStream::connect(addr).unwrap();
        s.write_all(b"SOURCE / HTTP/1.0\r\nAuthorization: Basic c291cmNlOmhhY2ttZQ==\r\nContent-Type: application/ogg\r\n\r\n").unwrap();
        let mut resp = [0u8; 12];
        s.read_exact(&mut resp).unwrap();
        assert_eq!(&resp, b"HTTP/1.0 200");
        s.write_all(&data).unwrap();
        drop(s);
        let mut titles = Vec::new();
        for _ in 0..2 {
            if let Ok(Msg::Track(t, _)) = rx.recv_timeout(Duration::from_secs(5)) {
                titles.push(t.title);
            }
        }
        assert_eq!(titles, vec!["テスト曲 One", "Second Song"]);
        let mut s = TcpStream::connect(addr).unwrap();
        s.write_all(b"GET /admin/metadata?mode=updinfo&mount=/&song=A+-+B HTTP/1.0\r\n\r\n").unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).unwrap();
        assert!(out.starts_with("HTTP/1.0 200 OK"));
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(Msg::Track(t, _)) => assert_eq!((t.artist.as_str(), t.title.as_str()), ("A", "B")),
            _ => panic!("no updinfo"),
        }
    }
}
