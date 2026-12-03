//! Config: optional `psv-agent.toml` next to the exe (or --config), plus CLI overrides.

use serde::Deserialize;
use std::path::PathBuf;

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
pub struct Config {
    pub icecast_bind: String,
    pub http_bind: String,
    pub icecast_port: u16,
    pub http_enabled: bool,
    pub http_port: u16,
    pub ble_enabled: bool,
    /// BLE notifications kept in flight at once (1 = strictly one at a time).
    pub ble_notify_window: usize,
    /// Request ThroughputOptimized connection parameters (Windows 11). Set false if disconnects increase.
    pub ble_tune_link: bool,
    pub collection_path: Option<PathBuf>,
    pub art_max_px: u32,
    pub art_max_bytes: usize,
    /// Extra music folders for the filesystem artwork fallback (tracks not yet in collection.nml).
    pub music_dirs: Vec<String>,
    /// Also derive music folders from collection.nml paths.
    pub music_dirs_auto: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            icecast_bind: "127.0.0.1".into(),
            http_bind: "0.0.0.0".into(),
            icecast_port: 8000,
            http_enabled: true,
            http_port: 8080,
            ble_enabled: true,
            ble_notify_window: 8,
            ble_tune_link: true,
            collection_path: None,
            art_max_px: 360,
            art_max_bytes: 24 * 1024,
            music_dirs: Vec::new(),
            music_dirs_auto: true,
        }
    }
}

pub const USAGE: &str = "psv-agent [--config FILE] [--collection FILE] [--icecast-port N] [--http-port N] [--no-http] [--no-ble]";

/// Returns (config, source description).
pub fn load() -> Result<(Config, String), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut cfg_path: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--config" {
            cfg_path = args.get(i + 1).map(PathBuf::from);
        }
        i += 1;
    }
    let explicit = cfg_path.is_some();
    let cfg_path = cfg_path.or_else(|| std::env::current_exe().ok().and_then(|p| p.parent().map(|d| d.join("psv-agent.toml"))));
    let mut src = "defaults".to_string();
    let mut cfg = Config::default();
    if let Some(p) = &cfg_path {
        match std::fs::read_to_string(p) {
            Ok(s) => {
                cfg = toml::from_str(&s).map_err(|e| format!("{}: {e}", p.display()))?;
                src = p.display().to_string();
            }
            Err(e) if explicit => return Err(format!("{}: {e}", p.display())),
            Err(_) => {}
        }
    }
    let mut i = 0;
    while i < args.len() {
        let next = || args.get(i + 1).cloned().ok_or_else(|| format!("{} needs a value\n{USAGE}", args[i]));
        match args[i].as_str() {
            "--config" => i += 1,
            "--collection" => {
                cfg.collection_path = Some(PathBuf::from(next()?));
                i += 1;
            }
            "--icecast-port" => {
                cfg.icecast_port = next()?.parse().map_err(|e| format!("--icecast-port: {e}"))?;
                i += 1;
            }
            "--http-port" => {
                cfg.http_port = next()?.parse().map_err(|e| format!("--http-port: {e}"))?;
                i += 1;
            }
            "--no-http" => cfg.http_enabled = false,
            "--no-ble" => cfg.ble_enabled = false,
            "-h" | "--help" => return Err(USAGE.into()),
            other => return Err(format!("unknown argument: {other}\n{USAGE}")),
        }
        i += 1;
    }
    Ok((cfg, src))
}

#[cfg(test)]
mod tests {
    #[test]
    fn parse_toml() {
        let c: super::Config = toml::from_str("http_port = 9090\ncollection_path = 'C:\\x\\collection.nml'\n").unwrap();
        assert_eq!(c.http_port, 9090);
        assert_eq!(c.icecast_port, 8000);
        assert!(c.collection_path.is_some());
        assert_eq!(c.art_max_px, 360);
        assert_eq!(c.art_max_bytes, 24 * 1024);
        assert!(c.music_dirs.is_empty() && c.music_dirs_auto);
        let c: super::Config = toml::from_str("music_dirs = ['D:\\DJ']\nmusic_dirs_auto = false\n").unwrap();
        assert_eq!(c.music_dirs, vec!["D:\\DJ".to_string()]);
        assert!(!c.music_dirs_auto);
    }
}
