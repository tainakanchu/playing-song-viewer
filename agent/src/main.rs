//! psv-agent: Traktor -> (fake Icecast) -> now-playing over BLE / LAN.

mod art;
mod ble;
mod config;
mod fsindex;
mod http;
mod httpreq;
mod hub;
mod icecast;
mod nml;
mod ogg;
mod pipeline;

use std::io::Write;
use std::sync::mpsc::{self, SyncSender};
use std::sync::OnceLock;
use std::time::Duration;

static LOG_TX: OnceLock<SyncSender<String>> = OnceLock::new();

/// Never blocks: lines go to a dedicated logger thread (dropped if its queue is full,
/// e.g. while the console is frozen by a text selection).
pub fn log(msg: &str) {
    let line = format!("[{}] {msg}", chrono::Local::now().format("%H:%M:%S"));
    match LOG_TX.get() {
        Some(tx) => {
            let _ = tx.try_send(line);
        }
        None => println!("{line}"), // tests / before init
    }
}

fn init_logger() {
    let (tx, rx) = mpsc::sync_channel::<String>(1024);
    let spawned = std::thread::Builder::new().name("logger".into()).spawn(move || {
        for line in rx {
            let mut out = std::io::stdout().lock();
            let _ = writeln!(out, "{line}");
            let _ = out.flush();
        }
    });
    if spawned.is_ok() {
        let _ = LOG_TX.set(tx);
    }
}

/// Disable console QuickEdit so an accidental click/selection can't freeze stdout.
#[cfg(windows)]
fn disable_quick_edit() {
    use windows::Win32::System::Console::{GetConsoleMode, GetStdHandle, SetConsoleMode, CONSOLE_MODE, STD_INPUT_HANDLE};
    unsafe {
        if let Ok(h) = GetStdHandle(STD_INPUT_HANDLE) {
            let mut mode = CONSOLE_MODE(0);
            if GetConsoleMode(h, &mut mode).is_ok() {
                let new = CONSOLE_MODE((mode.0 & !0x0040) | 0x0080); // -QUICK_EDIT, +EXTENDED_FLAGS
                let _ = SetConsoleMode(h, new);
            }
        }
    }
}

#[cfg(not(windows))]
fn disable_quick_edit() {}

fn lan_ipv4s() -> Vec<std::net::Ipv4Addr> {
    let mut v: Vec<std::net::Ipv4Addr> = if_addrs::get_if_addrs()
        .unwrap_or_default()
        .into_iter()
        .filter_map(|i| match i.ip() {
            std::net::IpAddr::V4(a) if !a.is_loopback() && !a.is_link_local() => Some(a),
            _ => None,
        })
        .collect();
    // private LAN ranges first (192.168 > 10 > 172), then others
    v.sort_by_key(|a| {
        let o = a.octets();
        match o {
            [192, 168, ..] => 0,
            [10, ..] => 1,
            [172, b, ..] if (16..32).contains(&b) => 2,
            _ => 3,
        }
    });
    v.dedup();
    v
}

fn qr(text: &str) -> String {
    match qrcode::QrCode::new(text.as_bytes()) {
        Ok(c) => c
            .render::<qrcode::render::unicode::Dense1x2>()
            .dark_color(qrcode::render::unicode::Dense1x2::Light)
            .light_color(qrcode::render::unicode::Dense1x2::Dark)
            .quiet_zone(true)
            .build(),
        Err(e) => format!("(QR error: {e})"),
    }
}

fn main() {
    let (cfg, cfg_src) = match config::load() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };
    disable_quick_edit();
    println!("==============================================================");
    println!(" psv-agent {}  (Playing Song Viewer agent)", env!("CARGO_PKG_VERSION"));
    println!(" config: {cfg_src}");
    println!("==============================================================");

    // icecast (bind first: if the port is taken, nothing else should start)
    let ice_addr = format!("{}:{}", cfg.icecast_bind, cfg.icecast_port);
    let ice_listener = match icecast::bind(&ice_addr) {
        Ok(l) => l,
        Err(e) => {
            eprintln!();
            eprintln!("!!! Icecast受信ポート {ice_addr} を開けません: {e}");
            eprintln!("!!! psv-agent が既に起動中か、ポート {} が使用中です (本物の Icecast が動いていませんか?)", cfg.icecast_port);
            eprintln!();
            std::thread::sleep(Duration::from_secs(5));
            std::process::exit(1);
        }
    };
    init_logger();

    let hub = hub::Hub::new();
    let (tx, rx) = mpsc::channel::<pipeline::Msg>();

    // collection
    let coll_path = cfg.collection_path.clone().or_else(nml::detect_collection);
    let coll = nml::Collection::new(coll_path.clone());
    let coll_line = match &coll_path {
        Some(p) => format!("読み込み中… {}", p.display()),
        None => "NG: collection.nml が見つかりません (--collection で指定可)".into(),
    };
    // filesystem fallback for tracks not (yet) in collection.nml
    let music = {
        let ntx = std::sync::Mutex::new(tx.clone());
        fsindex::MusicFiles::new(cfg.music_dirs.clone(), cfg.music_dirs_auto, move || {
            let _ = ntx.lock().unwrap_or_else(|e| e.into_inner()).send(pipeline::Msg::FsIndexReady);
        })
    };
    if !cfg.music_dirs.is_empty() {
        // configured folders: start right away (collection roots are added once it is loaded)
        music.set_collection_paths(std::iter::empty());
    }
    music.start_periodic();
    {
        let (tx, coll2, music) = (tx.clone(), coll.clone(), music.clone());
        coll.start_load(move |r| match r {
            Ok(_) => pipeline::collection_loaded(&coll2, &music, &tx),
            Err(e) => {
                log(&format!("collection: NG {e}"));
                // still scan the auto/configured folders (none auto without a collection)
                music.set_collection_paths(std::iter::empty());
            }
        });
    }

    let ice_line = {
        let (tx, hub) = (tx.clone(), hub.clone());
        std::thread::Builder::new().name("icecast".into()).spawn(move || icecast::serve(ice_listener, tx, hub)).ok();
        format!("OK  {ice_addr}  (Traktor: アドレス 127.0.0.1 / port {} / mount 空 / pw 任意)", cfg.icecast_port)
    };

    // pipeline
    {
        let p = pipeline::Pipeline::new(hub.clone(), coll.clone(), music.clone(), tx.clone(), cfg.art_max_px, cfg.art_max_bytes);
        std::thread::Builder::new().name("pipeline".into()).spawn(move || p.run(rx)).expect("spawn pipeline");
    }


    // http
    let ips = lan_ipv4s();
    let mut urls: Vec<String> = Vec::new();
    let http_line = if cfg.http_enabled {
        let addr = format!("{}:{}", cfg.http_bind, cfg.http_port);
        match http::bind(&addr) {
            Ok(l) => {
                let hub = hub.clone();
                std::thread::Builder::new().name("http".into()).spawn(move || http::serve(l, hub)).ok();
                urls = ips.iter().map(|ip| format!("http://{ip}:{}/", cfg.http_port)).collect();
                format!(
                    "OK  {addr}  (viewer: {})",
                    if http::has_embedded_viewer() { "embedded www" } else { "placeholder page" }
                )
            }
            Err(e) => format!("NG  {addr}: {e}"),
        }
    } else {
        "無効 (config)".into()
    };

    // ble
    let ble_line = if cfg.ble_enabled {
        match ble::start(hub.clone(), cfg.ble_notify_window, cfg.ble_tune_link) {
            Ok(s) => format!("OK  advertising ({s})  service {:032x}", ble::SERVICE_UUID),
            Err(e) => format!("NG  {e}"),
        }
    } else {
        "無効 (config)".into()
    };

    println!("--------------------------------------------------------------");
    println!(" Icecast受信 : {ice_line}");
    println!(" Collection  : {coll_line}");
    println!(" BLE         : {ble_line}");
    println!(" LAN HTTP    : {http_line}");
    for u in &urls {
        println!("               {u}");
    }
    if let Some(u) = urls.first() {
        println!("{}", qr(u));
        println!("  ↑ {u}");
    }
    println!("--------------------------------------------------------------");
    println!(" 曲が変わるとここに ▶ が表示されます。終了は Ctrl+C / ウィンドウを閉じる。");
    println!();

    drop(tx);
    loop {
        std::thread::sleep(Duration::from_secs(3600));
    }
}
