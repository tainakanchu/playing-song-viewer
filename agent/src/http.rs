//! LAN HTTP fallback: /api/state, /api/art, /api/events (SSE), embedded static files.

use crate::httpreq::read_head;
use crate::hub::Hub;
use include_dir::{include_dir, Dir};
use std::io::{BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::Arc;
use std::time::Duration;

static WWW: Dir<'_> = include_dir!("$CARGO_MANIFEST_DIR/www");

const PLACEHOLDER: &str = r#"<!doctype html><html><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1"><title>psv-agent</title>
<style>body{background:#000;color:#fff;font-family:sans-serif;display:flex;flex-direction:column;align-items:center;justify-content:center;height:100vh;margin:0;text-align:center}img{max-width:80vw;max-height:60vh}#t{font-size:2em;margin-top:.5em}#a{opacity:.7}</style></head>
<body><img id="i" alt=""><div id="t"></div><div id="a"></div>
<script>
function show(m){document.getElementById('t').textContent=m.title;document.getElementById('a').textContent=m.artist;var i=document.getElementById('i');if(m.hasArt){i.src='/api/art?seq='+m.seq;i.style.display=''}else{i.removeAttribute('src');i.style.display='none'}}
var es=new EventSource('/api/events');es.addEventListener('meta',function(e){show(JSON.parse(e.data))});
</script></body></html>"#;

pub fn bind(addr: &str) -> std::io::Result<TcpListener> {
    TcpListener::bind(addr)
}

pub fn has_embedded_viewer() -> bool {
    WWW.get_file("index.html").is_some()
}

pub fn serve(listener: TcpListener, hub: Arc<Hub>) {
    for conn in listener.incoming() {
        let Ok(stream) = conn else { continue };
        let hub = hub.clone();
        let _ = std::thread::Builder::new().name("http-conn".into()).spawn(move || {
            let _ = handle(stream, hub);
        });
    }
}

fn mime(path: &str) -> &'static str {
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json",
        "webmanifest" => "application/manifest+json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn respond(w: &mut TcpStream, status: &str, ctype: &str, body: &[u8], head_only: bool, extra: &str) -> std::io::Result<()> {
    write!(
        w,
        "HTTP/1.1 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Headers: *\r\nConnection: close\r\n{extra}\r\n",
        body.len()
    )?;
    if !head_only {
        w.write_all(body)?;
    }
    w.flush()
}

fn handle(stream: TcpStream, hub: Arc<Hub>) -> std::io::Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    stream.set_nodelay(true).ok();
    let mut w = stream.try_clone()?;
    let mut r = BufReader::new(stream);
    let Some(req) = read_head(&mut r)? else { return Ok(()) };
    let head = req.method == "HEAD";
    match (req.method.as_str(), req.path.as_str()) {
        ("OPTIONS", _) => respond(&mut w, "204 No Content", "text/plain", b"", true, "Access-Control-Allow-Methods: GET, OPTIONS\r\n"),
        ("GET" | "HEAD", "/api/state") => {
            let s = hub.snapshot();
            respond(&mut w, "200 OK", "application/json; charset=utf-8", s.meta_json().as_bytes(), head, "Cache-Control: no-store\r\n")
        }
        ("GET" | "HEAD", "/api/art") => {
            let s = hub.snapshot();
            let want: Option<u16> = req.query_param("seq").and_then(|v| v.parse().ok());
            match (&s.art, want) {
                (Some(a), None) => respond(&mut w, "200 OK", "image/jpeg", a, head, "Cache-Control: no-store\r\n"),
                (Some(a), Some(q)) if q == s.seq => {
                    respond(&mut w, "200 OK", "image/jpeg", a, head, "Cache-Control: no-store\r\n")
                }
                _ => respond(&mut w, "404 Not Found", "text/plain", b"no art", head, "Cache-Control: no-store\r\n"),
            }
        }
        ("GET", "/api/events") => sse(w, hub),
        ("GET" | "HEAD", p) => {
            let rel = p.trim_start_matches('/');
            let rel = if rel.is_empty() || rel.ends_with('/') { format!("{rel}index.html") } else { rel.to_string() };
            if rel.contains("..") {
                return respond(&mut w, "400 Bad Request", "text/plain", b"bad path", head, "");
            }
            if let Some(f) = WWW.get_file(&rel) {
                return respond(&mut w, "200 OK", mime(&rel), f.contents(), head, "Cache-Control: no-cache\r\n");
            }
            // SPA fallback for extension-less paths
            if !rel.rsplit('/').next().unwrap_or("").contains('.') || rel == "index.html" {
                if let Some(f) = WWW.get_file("index.html") {
                    return respond(&mut w, "200 OK", "text/html; charset=utf-8", f.contents(), head, "Cache-Control: no-cache\r\n");
                }
                return respond(&mut w, "200 OK", "text/html; charset=utf-8", PLACEHOLDER.as_bytes(), head, "Cache-Control: no-cache\r\n");
            }
            respond(&mut w, "404 Not Found", "text/plain", b"not found", head, "")
        }
        _ => respond(&mut w, "405 Method Not Allowed", "text/plain", b"", head, ""),
    }
}

fn sse(mut w: TcpStream, hub: Arc<Hub>) -> std::io::Result<()> {
    w.write_all(
        b"HTTP/1.1 200 OK\r\nContent-Type: text/event-stream; charset=utf-8\r\nCache-Control: no-store\r\nAccess-Control-Allow-Origin: *\r\nConnection: keep-alive\r\nX-Accel-Buffering: no\r\n\r\nretry: 2000\n\n",
    )?;
    let mut s = hub.snapshot();
    write!(w, "event: meta\ndata: {}\n\n", s.meta_json())?;
    w.flush()?;
    loop {
        let n = hub.wait_change(s.version, Duration::from_secs(15));
        if n.version == s.version {
            w.write_all(b": ping\n\n")?;
        } else {
            write!(w, "event: meta\ndata: {}\n\n", n.meta_json())?;
        }
        w.flush()?;
        s = n;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hub::Meta;
    use std::io::Read;

    fn get(addr: std::net::SocketAddr, path: &str) -> (String, Vec<u8>) {
        let mut s = TcpStream::connect(addr).unwrap();
        write!(s, "GET {path} HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).unwrap();
        let pos = out.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
        (String::from_utf8_lossy(&out[..pos]).into_owned(), out[pos + 4..].to_vec())
    }

    #[test]
    fn api_endpoints() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let hub = Hub::new();
        let h2 = hub.clone();
        std::thread::spawn(move || serve(l, h2));
        let (h, b) = get(addr, "/api/state");
        assert!(h.contains("200 OK") && h.contains("Access-Control-Allow-Origin: *"));
        assert!(String::from_utf8_lossy(&b).contains("\"seq\":0"));
        assert!(get(addr, "/api/art").0.contains("404"));
        let s = hub.publish(Meta { title: "T".into(), ..Default::default() }, Some(Arc::new(vec![0xFF, 0xD8, 1])));
        let (h, b) = get(addr, &format!("/api/art?seq={}", s.seq));
        assert!(h.contains("image/jpeg"));
        assert_eq!(b, vec![0xFF, 0xD8, 1]);
        assert!(get(addr, "/api/art?seq=999").0.contains("404"));
        let (h, _) = get(addr, "/");
        assert!(h.contains("text/html"));

        // SSE: initial + change
        let mut s = TcpStream::connect(addr).unwrap();
        s.write_all(b"GET /api/events HTTP/1.1\r\n\r\n").unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        hub.publish(Meta { title: "Next".into(), ..Default::default() }, None);
        let mut acc = Vec::new();
        let mut buf = [0u8; 1024];
        while !String::from_utf8_lossy(&acc).contains("Next") {
            let n = s.read(&mut buf).unwrap();
            assert!(n > 0);
            acc.extend_from_slice(&buf[..n]);
        }
        let txt = String::from_utf8_lossy(&acc);
        assert!(txt.contains("text/event-stream"));
        assert_eq!(txt.matches("event: meta").count(), 2);
    }
}
