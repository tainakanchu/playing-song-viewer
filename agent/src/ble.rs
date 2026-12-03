#![cfg_attr(not(windows), allow(dead_code))]
//! BLE GATT peripheral. Framing is portable (and unit tested); the WinRT
//! implementation lives in `win` and is compiled only on Windows.

use crate::hub::{Hub, Snapshot};
use std::sync::Arc;

pub const SERVICE_UUID: u128 = 0x7a1f0001_5c8e_4b4e_9a6b_3d2f1e0c0b01;

pub const STREAM_UUID: u128 = 0x7a1f0002_5c8e_4b4e_9a6b_3d2f1e0c0b01;

pub const CONTROL_UUID: u128 = 0x7a1f0003_5c8e_4b4e_9a6b_3d2f1e0c0b01;

pub const TYPE_META: u8 = 1;
pub const TYPE_ART: u8 = 2;
pub const HEADER_LEN: usize = 7;
pub const DEFAULT_CHUNK: usize = 180;

/// Chunk payload size from subscribed clients' MaxPduSize values.
pub fn chunk_payload_size(max_pdus: &[u16]) -> usize {
    match max_pdus.iter().copied().filter(|&p| p > 0).min() {
        None => DEFAULT_CHUNK,
        Some(pdu) => (pdu as i64 - 3 - HEADER_LEN as i64).clamp(13, 500) as usize,
    }
}

/// Split `data` into frames: [type][seq LE][index LE][total LE][payload].
/// Empty data -> single frame with total=0 and no payload.
pub fn frames(kind: u8, seq: u16, data: &[u8], chunk: usize) -> Vec<Vec<u8>> {
    let chunk = chunk.max(1);
    let hdr = |idx: u16, total: u16| {
        let mut v = Vec::with_capacity(HEADER_LEN + chunk);
        v.push(kind);
        v.extend_from_slice(&seq.to_le_bytes());
        v.extend_from_slice(&idx.to_le_bytes());
        v.extend_from_slice(&total.to_le_bytes());
        v
    };
    if data.is_empty() {
        return vec![hdr(0, 0)];
    }
    let total = data.len().div_ceil(chunk);
    if total > u16::MAX as usize {
        // can't be framed: degrade to "nothing for this (type, seq)"
        crate::log(&format!("ble: payload too large to frame ({} bytes, type {kind}); sending total=0", data.len()));
        return vec![hdr(0, 0)];
    }
    data.chunks(chunk)
        .enumerate()
        .map(|(i, c)| {
            let mut f = hdr(i as u16, total as u16);
            f.extend_from_slice(c);
            f
        })
        .collect()
}

/// All frames for a state: meta first, then art (or the "no art" frame).
pub fn frames_for(s: &Snapshot, chunk: usize) -> Vec<Vec<u8>> {
    let mut v = frames(TYPE_META, s.seq, s.meta_json().as_bytes(), chunk);
    let art: &[u8] = s.art.as_ref().map(|a| a.as_slice()).unwrap_or(&[]);
    v.extend(frames(TYPE_ART, s.seq, art, chunk));
    v
}

/// Start the BLE peripheral. Returns a human-readable status line for the banner.
pub fn start(hub: Arc<Hub>) -> Result<String, String> {
    #[cfg(windows)]
    {
        win::start(hub)
    }
    #[cfg(not(windows))]
    {
        let _ = hub;
        Err("BLE は Windows ビルドでのみ有効 (このビルドはスタブ)".into())
    }
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::mpsc;
    use std::time::{Duration, Instant};
    use windows::core::{Result as WinResult, GUID, HSTRING};
    use windows::Devices::Bluetooth::GenericAttributeProfile::*;
    use windows::Devices::Bluetooth::{BluetoothAdapter, BluetoothError};
    use windows::Foundation::{AsyncStatus, TypedEventHandler};
    use windows::Storage::Streams::{DataReader, DataWriter};

    struct Server {
        provider: GattServiceProvider,
        stream: GattLocalCharacteristic,
        _control: GattLocalCharacteristic,
    }

    fn err<T>(what: &str, e: BluetoothError) -> std::result::Result<T, String> {
        Err(format!("{what} failed: BluetoothError({})", e.0))
    }

    fn setup(resend: Arc<AtomicBool>, hub: Arc<Hub>) -> std::result::Result<(Server, String), String> {
        let w = |e: windows::core::Error| e.message().to_string() + &format!(" (0x{:08X})", e.code().0);
        let adapter = BluetoothAdapter::GetDefaultAsync()
            .and_then(|op| op.get())
            .map_err(|e| format!("Bluetooth アダプタが見つかりません: {}", w(e)))?;
        let le = adapter.IsLowEnergySupported().unwrap_or(false);
        let periph = adapter.IsPeripheralRoleSupported().unwrap_or(false);
        crate::log(&format!("ble: adapter LE={le} PeripheralRoleSupported={periph}"));
        if !periph {
            return Err("このアダプタは Peripheral ロール非対応 (IsPeripheralRoleSupported=false)".into());
        }

        let res = GattServiceProvider::CreateAsync(GUID::from_u128(SERVICE_UUID)).and_then(|o| o.get()).map_err(w)?;
        if res.Error().map_err(w)? != BluetoothError::Success {
            return err("GattServiceProvider::CreateAsync", res.Error().map_err(w)?);
        }
        let provider = res.ServiceProvider().map_err(w)?;
        let service = provider.Service().map_err(w)?;

        // STREAM: Notify + Read(empty)
        let p = GattLocalCharacteristicParameters::new().map_err(w)?;
        p.SetCharacteristicProperties(GattCharacteristicProperties::Notify | GattCharacteristicProperties::Read).map_err(w)?;
        p.SetReadProtectionLevel(GattProtectionLevel::Plain).map_err(w)?;
        p.SetUserDescription(&HSTRING::from("psv stream")).map_err(w)?;
        let r = service.CreateCharacteristicAsync(GUID::from_u128(STREAM_UUID), &p).and_then(|o| o.get()).map_err(w)?;
        if r.Error().map_err(w)? != BluetoothError::Success {
            return err("CreateCharacteristic(stream)", r.Error().map_err(w)?);
        }
        let stream = r.Characteristic().map_err(w)?;

        // CONTROL: Write + WriteWithoutResponse
        let p = GattLocalCharacteristicParameters::new().map_err(w)?;
        p.SetCharacteristicProperties(GattCharacteristicProperties::Write | GattCharacteristicProperties::WriteWithoutResponse).map_err(w)?;
        p.SetWriteProtectionLevel(GattProtectionLevel::Plain).map_err(w)?;
        p.SetUserDescription(&HSTRING::from("psv control")).map_err(w)?;
        let r = service.CreateCharacteristicAsync(GUID::from_u128(CONTROL_UUID), &p).and_then(|o| o.get()).map_err(w)?;
        if r.Error().map_err(w)? != BluetoothError::Success {
            return err("CreateCharacteristic(control)", r.Error().map_err(w)?);
        }
        let control = r.Characteristic().map_err(w)?;

        // handlers
        stream
            .ReadRequested(&TypedEventHandler::<GattLocalCharacteristic, GattReadRequestedEventArgs>::new(|_, args| {
                if let Some(args) = args.as_ref() {
                    let d = args.GetDeferral()?;
                    if let Ok(req) = args.GetRequestAsync().and_then(|o| o.get()) {
                        let wr = DataWriter::new()?;
                        let _ = req.RespondWithValue(&wr.DetachBuffer()?);
                    }
                    d.Complete()?;
                }
                Ok(())
            }))
            .map_err(w)?;

        let rs = resend.clone();
        let hb = hub.clone();
        control
            .WriteRequested(&TypedEventHandler::<GattLocalCharacteristic, GattWriteRequestedEventArgs>::new(move |_, args| {
                if let Some(args) = args.as_ref() {
                    let d = args.GetDeferral()?;
                    if let Ok(req) = args.GetRequestAsync().and_then(|o| o.get()) {
                        let buf = req.Value()?;
                        let len = buf.Length()? as usize;
                        let mut v = vec![0u8; len];
                        if len > 0 {
                            DataReader::FromBuffer(&buf)?.ReadBytes(&mut v)?;
                        }
                        let resend_req = v.first() == Some(&0x01);
                        if resend_req {
                            rs.store(true, Ordering::SeqCst);
                            hb.poke();
                        }
                        if req.Option()? == GattWriteOption::WriteWithResponse {
                            let _ = req.Respond();
                        }
                        if resend_req {
                            crate::log("ble: resend requested (0x01)");
                        }
                    }
                    d.Complete()?;
                }
                Ok(())
            }))
            .map_err(w)?;

        let rs = resend.clone();
        let hb = hub.clone();
        let last_count = Arc::new(AtomicU32::new(0));
        stream
            .SubscribedClientsChanged(&TypedEventHandler::<GattLocalCharacteristic, windows::core::IInspectable>::new(move |ch, _| {
                if let Some(ch) = ch.as_ref() {
                    let clients = ch.SubscribedClients()?;
                    let n = clients.Size()?;
                    let pdus: Vec<String> = (0..n)
                        .filter_map(|i| clients.GetAt(i).ok())
                        .map(|c| c.Session().and_then(|s| s.MaxPduSize()).map(|p| p.to_string()).unwrap_or("?".into()))
                        .collect();
                    let prev = last_count.swap(n, Ordering::SeqCst);
                    crate::log(&format!("ble: subscribed clients {prev} -> {n} (MaxPduSize: [{}])", pdus.join(", ")));
                    if n > prev {
                        // new subscriber: proactively send current state after ~300ms
                        let (rs, hb) = (rs.clone(), hb.clone());
                        let _ = std::thread::Builder::new().name("ble-sub".into()).spawn(move || {
                            std::thread::sleep(Duration::from_millis(300));
                            rs.store(true, Ordering::SeqCst);
                            hb.poke();
                        });
                    }
                }
                Ok(())
            }))
            .map_err(w)?;

        provider
            .AdvertisementStatusChanged(&TypedEventHandler::<GattServiceProvider, GattServiceProviderAdvertisementStatusChangedEventArgs>::new(|_, a| {
                if let Some(a) = a.as_ref() {
                    crate::log(&format!("ble: advertisement status = {} (error {})", status_name(a.Status()?), a.Error()?.0));
                }
                Ok(())
            }))
            .map_err(w)?;

        let adv = GattServiceProviderAdvertisingParameters::new().map_err(w)?;
        adv.SetIsConnectable(true).map_err(w)?;
        adv.SetIsDiscoverable(true).map_err(w)?;
        provider.StartAdvertisingWithParameters(&adv).map_err(|e| format!("StartAdvertising failed: {}", w(e)))?;

        // wait briefly for advertisement status
        let t0 = Instant::now();
        let mut status = provider.AdvertisementStatus().map_err(w)?;
        while status != GattServiceProviderAdvertisementStatus::Started && t0.elapsed() < Duration::from_secs(3) {
            std::thread::sleep(Duration::from_millis(50));
            status = provider.AdvertisementStatus().map_err(w)?;
        }
        let st = match status {
            s if s == GattServiceProviderAdvertisementStatus::Started => "Started".to_string(),
            s if s == GattServiceProviderAdvertisementStatus::StartedWithoutAllAdvertisementData => {
                "StartedWithoutAllAdvertisementData".to_string()
            }
            s if s == GattServiceProviderAdvertisementStatus::Aborted => {
                return Err("advertising Aborted (Bluetooth がオフ?)".into());
            }
            s => format!("status={}", s.0),
        };
        Ok((Server { provider, stream, _control: control }, st))
    }

    fn status_name(s: GattServiceProviderAdvertisementStatus) -> &'static str {
        match s.0 {
            0 => "Created",
            1 => "Stopped",
            2 => "Started",
            3 => "Aborted",
            4 => "StartedWithoutAllAdvertisementData",
            _ => "Unknown",
        }
    }

    fn notify(ch: &GattLocalCharacteristic, data: &[u8]) -> std::result::Result<(), String> {
        let w = |e: windows::core::Error| format!("{} (0x{:08X})", e.message(), e.code().0);
        let dw = DataWriter::new().map_err(w)?;
        dw.WriteBytes(data).map_err(w)?;
        let buf = dw.DetachBuffer().map_err(w)?;
        let op = ch.NotifyValueAsync(&buf).map_err(w)?;
        let t0 = Instant::now();
        loop {
            let st = op.Status().map_err(w)?;
            if st != AsyncStatus::Started {
                break;
            }
            if t0.elapsed() > Duration::from_secs(5) {
                let _ = op.Cancel();
                return Err("NotifyValueAsync timeout".into());
            }
            std::thread::sleep(Duration::from_millis(1));
        }
        let results = op.GetResults().map_err(w)?;
        // per-client status: log failures (rate limited)
        static FAILS: AtomicU32 = AtomicU32::new(0);
        for r in results {
            if let Ok(st) = r.Status() {
                if st != GattCommunicationStatus::Success {
                    let n = FAILS.fetch_add(1, Ordering::Relaxed) + 1;
                    if n <= 10 || n % 100 == 0 {
                        let pe = r.ProtocolError().ok().and_then(|p| p.Value().ok());
                        crate::log(&format!("ble: notify to a client failed: status={} protocolError={pe:?} (#{n})", st.0));
                    }
                }
            }
        }
        Ok(())
    }

    fn client_pdus(ch: &GattLocalCharacteristic) -> WinResult<Vec<u16>> {
        let clients = ch.SubscribedClients()?;
        let mut v = Vec::new();
        for i in 0..clients.Size()? {
            let c = clients.GetAt(i)?;
            let pdu = c.Session().and_then(|s| s.MaxPduSize()).or_else(|_| c.MaxNotificationSize().map(|m| m + 3)).unwrap_or(0);
            v.push(pdu);
        }
        Ok(v)
    }

    fn run(server: &Server, hub: Arc<Hub>, resend: Arc<AtomicBool>) {
        let mut sent_version = 0u64;
        let mut last_check = Instant::now();
        loop {
            if last_check.elapsed() > Duration::from_secs(5) {
                last_check = Instant::now();
                match server.provider.AdvertisementStatus() {
                    Ok(st) if st == GattServiceProviderAdvertisementStatus::Aborted
                        || st == GattServiceProviderAdvertisementStatus::Stopped =>
                    {
                        crate::log(&format!("ble: advertising {} — 再セットアップします", status_name(st)));
                        return;
                    }
                    _ => {}
                }
            }
            let force = resend.swap(false, Ordering::SeqCst);
            let s = hub.snapshot();
            if s.version == 0 || (s.version == sent_version && !force) {
                hub.wait_change(s.version, Duration::from_millis(500));
                continue;
            }
            let pdus = match client_pdus(&server.stream) {
                Ok(p) => p,
                Err(e) => {
                    crate::log(&format!("ble: SubscribedClients error: {e}"));
                    std::thread::sleep(Duration::from_millis(500));
                    continue;
                }
            };
            if pdus.is_empty() {
                sent_version = s.version; // nobody listening; client will ask with 0x01
                continue;
            }
            let chunk = chunk_payload_size(&pdus);
            let frames = frames_for(&s, chunk);
            let t0 = Instant::now();
            let mut ok = true;
            for f in &frames {
                if hub.version() != s.version {
                    ok = false; // newer state: abort and send the new one
                    break;
                }
                if let Err(e) = notify(&server.stream, f) {
                    crate::log(&format!("ble: notify error: {e}"));
                    ok = false;
                    std::thread::sleep(Duration::from_millis(200));
                    break;
                }
            }
            if ok {
                sent_version = s.version;
                crate::log(&format!(
                    "ble: sent seq={} {} frames (chunk {chunk}B, art {}KB) to {} client(s) in {}ms",
                    s.seq,
                    frames.len(),
                    s.art.as_ref().map(|a| a.len().div_ceil(1024)).unwrap_or(0),
                    pdus.len(),
                    t0.elapsed().as_millis()
                ));
            }
        }
    }

    pub fn start(hub: Arc<Hub>) -> std::result::Result<String, String> {
        let (tx, rx) = mpsc::channel::<std::result::Result<String, String>>();
        std::thread::Builder::new()
            .name("ble".into())
            .spawn(move || {
                let resend = Arc::new(AtomicBool::new(false));
                let mut first = true;
                loop {
                    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| setup(resend.clone(), hub.clone())))
                        .unwrap_or_else(|_| Err("panic during BLE setup".into()));
                    match r {
                        Ok((server, st)) => {
                            if first {
                                let _ = tx.send(Ok(st));
                            } else {
                                crate::log(&format!("ble: advertising restarted ({st})"));
                            }
                            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                run(&server, hub.clone(), resend.clone())
                            }));
                            if r.is_err() {
                                crate::log("ble: panic in sender loop — 15秒後に再セットアップ");
                            }
                            let _ = server.provider.StopAdvertising();
                            drop(server);
                        }
                        Err(e) => {
                            if first {
                                let _ = tx.send(Err(e.clone()));
                            }
                            crate::log(&format!("ble: setup failed: {e} — 15秒後に再試行"));
                        }
                    }
                    first = false;
                    std::thread::sleep(Duration::from_secs(15));
                }
            })
            .map_err(|e| e.to_string())?;
        rx.recv_timeout(Duration::from_secs(15)).unwrap_or_else(|_| Err("BLE 初期化タイムアウト (バックグラウンドで継続)".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::hub::Meta;

    #[test]
    fn chunk_sizes() {
        assert_eq!(chunk_payload_size(&[]), 180);
        assert_eq!(chunk_payload_size(&[23]), 13);
        assert_eq!(chunk_payload_size(&[517, 185]), 175);
        assert_eq!(chunk_payload_size(&[517]), 500);
        assert_eq!(chunk_payload_size(&[0]), 180);
    }

    #[test]
    fn framing_roundtrip() {
        let data: Vec<u8> = (0..1000u32).map(|i| i as u8).collect();
        let f = frames(TYPE_ART, 0xABCD, &data, 180);
        assert_eq!(f.len(), 6);
        assert_eq!(&f[0][..7], &[2, 0xCD, 0xAB, 0, 0, 6, 0]);
        assert_eq!(&f[5][..7], &[2, 0xCD, 0xAB, 5, 0, 6, 0]);
        assert_eq!(f[5].len(), 7 + 100);
        let joined: Vec<u8> = f.iter().flat_map(|x| x[7..].to_vec()).collect();
        assert_eq!(joined, data);
        let huge = frames(TYPE_ART, 9, &vec![0u8; 70_000], 1);
        assert_eq!(huge, vec![vec![2, 9, 0, 0, 0, 0, 0]]);
        let none = frames(TYPE_ART, 1, &[], 180);
        assert_eq!(none, vec![vec![2, 1, 0, 0, 0, 0, 0]]);
    }

    #[test]
    fn frames_for_snapshot() {
        let s = Snapshot { seq: 3, meta: Meta { title: "x".into(), ..Default::default() }, art: None, version: 1 };
        let f = frames_for(&s, 500);
        assert_eq!(f.len(), 2);
        assert_eq!(f[0][0], TYPE_META);
        let json: serde_json::Value = serde_json::from_slice(&f[0][7..]).unwrap();
        assert_eq!(json["seq"], 3);
        assert_eq!(f[1], vec![2, 3, 0, 0, 0, 0, 0]);
    }
}
