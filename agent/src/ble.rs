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
/// `window`: notifications kept in flight at once (1 = one at a time).
pub fn start(hub: Arc<Hub>, window: usize, tune_link: bool) -> Result<String, String> {
    #[cfg(windows)]
    {
        win::start(hub, window.clamp(1, 64), tune_link)
    }
    #[cfg(not(windows))]
    {
        let _ = (hub, window, tune_link);
        Err("BLE は Windows ビルドでのみ有効 (このビルドはスタブ)".into())
    }
}

#[cfg(windows)]
mod win {
    use super::*;
    use std::collections::{HashMap, HashSet, VecDeque};
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
    use std::sync::{mpsc, Mutex};
    use std::time::{Duration, Instant};
    use windows::core::{Result as WinResult, GUID, HSTRING};
    use windows::Devices::Bluetooth::GenericAttributeProfile::*;
    use windows::Devices::Bluetooth::{
        BluetoothAdapter, BluetoothError, BluetoothLEDevice, BluetoothLEPreferredConnectionParameters,
        BluetoothLEPreferredConnectionParametersRequest, BluetoothLEPreferredConnectionParametersRequestStatus,
    };
    use windows::Foundation::Collections::IVectorView;
    use windows::Foundation::{AsyncOperationCompletedHandler, IAsyncOperation, TypedEventHandler};
    use windows::Storage::Streams::{DataReader, DataWriter};

    /// Per connected client: the device handle and the throughput-optimized
    /// connection-parameter request. Kept alive until the client unsubscribes,
    /// because closing/releasing the request lets Windows revert to defaults.
    struct Link {
        _dev: BluetoothLEDevice,
        req: Option<BluetoothLEPreferredConnectionParametersRequest>,
    }

    impl Drop for Link {
        fn drop(&mut self) {
            if let Some(r) = self.req.take() {
                let _ = r.Close();
            }
        }
    }

    type Links = Arc<Mutex<HashMap<String, Link>>>;

    /// Short, log-friendly form of a WinRT device id (the address part).
    fn short_id(id: &str) -> &str {
        id.rsplit(['-', '#']).next().unwrap_or(id)
    }

    fn conn_params_str(dev: &BluetoothLEDevice) -> String {
        let p = match dev.GetConnectionParameters() {
            Ok(p) => p,
            Err(e) => return format!("params n/a (0x{:08X})", e.code().0),
        };
        let iv = p.ConnectionInterval().map(|v| format!("{:.2}ms", v as f64 * 1.25)).unwrap_or("?".into());
        let lat = p.ConnectionLatency().map(|v| v.to_string()).unwrap_or("?".into());
        let to = p.LinkTimeout().map(|v| format!("{}ms", v as u32 * 10)).unwrap_or("?".into());
        let phy = dev
            .GetConnectionPhy()
            .and_then(|p| p.TransmitInfo())
            .map(|i| {
                if i.IsUncoded2MPhy().unwrap_or(false) {
                    "2M"
                } else if i.IsCodedPhy().unwrap_or(false) {
                    "Coded"
                } else {
                    "1M"
                }
            })
            .unwrap_or("?");
        format!("interval={iv} latency={lat} timeout={to} txPHY={phy}")
    }

    /// Best effort: ask Windows (11+) for a throughput-optimized connection
    /// (short connection interval) to this client. Errors are logged, never fatal.
    fn tune_link(id: &str, pdu: Option<u16>) -> Option<Link> {
        let sid = short_id(id).to_string();
        let dev = match BluetoothLEDevice::FromIdAsync(&HSTRING::from(id)).and_then(|o| o.get()) {
            Ok(d) => d,
            Err(e) => {
                crate::log(&format!("ble: [{sid}] BluetoothLEDevice::FromIdAsync failed: {} (0x{:08X})", e.message(), e.code().0));
                return None;
            }
        };
        let pdu = pdu.map(|p| p.to_string()).unwrap_or("?".into());
        crate::log(&format!("ble: [{sid}] link: MaxPduSize={pdu} {}", conn_params_str(&dev)));
        let sid2 = sid.clone();
        let _ = dev.ConnectionParametersChanged(&TypedEventHandler::<BluetoothLEDevice, windows::core::IInspectable>::new(
            move |d, _| {
                if let Some(d) = d.as_ref() {
                    crate::log(&format!("ble: [{sid2}] connection parameters changed: {}", conn_params_str(d)));
                }
                Ok(())
            },
        ));
        let req = match BluetoothLEPreferredConnectionParameters::ThroughputOptimized()
            .and_then(|p| dev.RequestPreferredConnectionParameters(&p))
        {
            Ok(r) => {
                let st = r.Status().map(|s| match s {
                    BluetoothLEPreferredConnectionParametersRequestStatus::Success => "Success".to_string(),
                    BluetoothLEPreferredConnectionParametersRequestStatus::DeviceNotAvailable => "DeviceNotAvailable".to_string(),
                    BluetoothLEPreferredConnectionParametersRequestStatus::AccessDenied => "AccessDenied".to_string(),
                    BluetoothLEPreferredConnectionParametersRequestStatus::Unspecified => "Unspecified".to_string(),
                    s => format!("{}", s.0),
                });
                crate::log(&format!("ble: [{sid}] ThroughputOptimized requested: status={}", st.unwrap_or_else(|e| format!("? (0x{:08X})", e.code().0))));
                Some(r)
            }
            Err(e) => {
                crate::log(&format!(
                    "ble: [{sid}] ThroughputOptimized not available (Windows 11 API): {} (0x{:08X})",
                    e.message(),
                    e.code().0
                ));
                None
            }
        };
        Some(Link { _dev: dev, req })
    }

    /// Sync tuned links with the current subscribers (runs off the event handler).
    /// `gen`/`cur`: only the latest subscription change is applied (threads may race).
    fn update_links(links: &Links, clients: Vec<(String, Option<u16>)>, gen: u64, cur: &AtomicU64) {
        let mut g = links.lock().unwrap_or_else(|e| e.into_inner());
        if cur.load(Ordering::SeqCst) != gen {
            return; // a newer change is pending; it will do the work
        }
        let ids: HashSet<&str> = clients.iter().map(|(id, _)| id.as_str()).collect();
        let gone: Vec<String> = g.keys().filter(|k| !ids.contains(k.as_str())).cloned().collect();
        for k in gone {
            crate::log(&format!("ble: [{}] unsubscribed; releasing connection-parameter request", short_id(&k)));
            g.remove(&k);
        }
        for (id, pdu) in clients {
            if g.contains_key(&id) {
                continue;
            }
            if let Some(l) = tune_link(&id, pdu) {
                g.insert(id, l);
            }
        }
    }

    struct Server {
        provider: GattServiceProvider,
        stream: GattLocalCharacteristic,
        _control: GattLocalCharacteristic,
    }

    fn err<T>(what: &str, e: BluetoothError) -> std::result::Result<T, String> {
        Err(format!("{what} failed: BluetoothError({})", e.0))
    }

    fn setup(resend: Arc<AtomicBool>, hub: Arc<Hub>, links: Links, tune_link: bool) -> std::result::Result<(Server, String), String> {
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
        let link_gen = Arc::new(AtomicU64::new(0));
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
                    // connection tuning does blocking WinRT calls: never in the event handler
                    let ids: Vec<(String, Option<u16>)> = (0..n)
                        .filter_map(|i| clients.GetAt(i).ok())
                        .filter_map(|c| c.Session().ok())
                        .filter_map(|s| {
                            let id = s.DeviceId().and_then(|d| d.Id()).ok()?.to_string_lossy();
                            Some((id, s.MaxPduSize().ok()))
                        })
                        .collect();
                    let (lk, lg) = (links.clone(), link_gen.clone());
                    let gen = lg.fetch_add(1, Ordering::SeqCst) + 1;
                    if tune_link {
                        let _ = std::thread::Builder::new().name("ble-link".into()).spawn(move || {
                            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| update_links(&lk, ids, gen, &lg)));
                        });
                    }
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

    type NotifyOp = IAsyncOperation<IVectorView<GattClientNotificationResult>>;

    fn werr(e: windows::core::Error) -> String {
        format!("{} (0x{:08X})", e.message(), e.code().0)
    }

    fn start_notify(ch: &GattLocalCharacteristic, data: &[u8]) -> std::result::Result<NotifyOp, String> {
        let dw = DataWriter::new().map_err(werr)?;
        dw.WriteBytes(data).map_err(werr)?;
        let buf = dw.DetachBuffer().map_err(werr)?;
        ch.NotifyValueAsync(&buf).map_err(werr)
    }

    /// Per-client status of a finished notification: log failures (rate limited).
    fn check_results(op: &NotifyOp) -> std::result::Result<(), String> {
        let results = op.GetResults().map_err(werr)?;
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

    const NOTIFY_TIMEOUT: Duration = Duration::from_secs(5);

    /// Send frames as notifications keeping up to `window` of them in flight
    /// (notifications on one characteristic are queued by WinRT in order), so
    /// the radio has the next packets ready at every connection event instead
    /// of idling while we wait for each completion.
    /// Returns Ok(false) if aborted (`abort()` became true) before all were queued.
    fn send_frames(
        ch: &GattLocalCharacteristic,
        frames: &[Vec<u8>],
        window: usize,
        abort: &dyn Fn() -> bool,
    ) -> std::result::Result<bool, String> {
        let (tx, rx) = mpsc::channel::<usize>();
        let mut q: VecDeque<(usize, NotifyOp)> = VecDeque::new();
        let mut done: HashSet<usize> = HashSet::new();
        let wait_oldest = |q: &mut VecDeque<(usize, NotifyOp)>, done: &mut HashSet<usize>| -> std::result::Result<(), String> {
            let Some((i, _)) = q.front() else { return Ok(()) };
            let i = *i;
            let deadline = Instant::now() + NOTIFY_TIMEOUT;
            while !done.remove(&i) {
                let left = deadline.saturating_duration_since(Instant::now());
                match rx.recv_timeout(left) {
                    Ok(j) => {
                        done.insert(j);
                    }
                    Err(_) => {
                        for (_, op) in q.iter() {
                            let _ = op.Cancel();
                        }
                        q.clear();
                        return Err("NotifyValueAsync timeout".into());
                    }
                }
            }
            let (_, op) = q.pop_front().expect("front exists");
            check_results(&op)
        };
        for (i, f) in frames.iter().enumerate() {
            if abort() {
                return Ok(false); // already-queued frames still go out, in order
            }
            while q.len() >= window {
                wait_oldest(&mut q, &mut done)?;
            }
            let op = start_notify(ch, f)?;
            let tx = tx.clone();
            // fires immediately if the op already completed
            op.SetCompleted(&AsyncOperationCompletedHandler::new(move |_, _| {
                let _ = tx.send(i);
                Ok(())
            }))
            .map_err(werr)?;
            q.push_back((i, op));
        }
        while !q.is_empty() {
            wait_oldest(&mut q, &mut done)?;
        }
        Ok(true)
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

    fn run(server: &Server, hub: Arc<Hub>, resend: Arc<AtomicBool>, window: usize) {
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
            let first_send = s.version != sent_version;
            let t0 = Instant::now();
            let abort = || hub.version() != s.version; // newer state: abort and send the new one
            match send_frames(&server.stream, &frames, window, &abort) {
                Ok(true) => {
                    sent_version = s.version;
                    let ms = t0.elapsed().as_secs_f64() * 1000.0;
                    let bytes: usize = frames.iter().map(|f| f.len()).sum();
                    let kbps = if ms > 0.0 { bytes as f64 / 1024.0 / (ms / 1000.0) } else { 0.0 };
                    let since = match (first_send, s.t_in) {
                        (true, Some(t)) => format!("; meta in -> art sent {}ms", t.elapsed().as_millis()),
                        _ if !first_send => " [resend]".to_string(),
                        _ => String::new(),
                    };
                    crate::log(&format!(
                        "ble: seq={} art={}KB frames={} chunk={chunk} in {ms:.0}ms ({kbps:.1} KB/s) to {} client(s), window {window}{since}",
                        s.seq,
                        s.art.as_ref().map(|a| a.len().div_ceil(1024)).unwrap_or(0),
                        frames.len(),
                        pdus.len(),
                    ));
                }
                Ok(false) => {
                    crate::log(&format!("ble: seq={} aborted after {}ms (newer track)", s.seq, t0.elapsed().as_millis()));
                }
                Err(e) => {
                    crate::log(&format!("ble: notify error: {e}"));
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
        }
    }

    pub fn start(hub: Arc<Hub>, window: usize, tune_link: bool) -> std::result::Result<String, String> {
        let (tx, rx) = mpsc::channel::<std::result::Result<String, String>>();
        std::thread::Builder::new()
            .name("ble".into())
            .spawn(move || {
                let resend = Arc::new(AtomicBool::new(false));
                crate::log(&format!("ble: notify window = {window}"));
                let mut first = true;
                loop {
                    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| setup(resend.clone(), hub.clone(), Links::default(), tune_link)))
                        .unwrap_or_else(|_| Err("panic during BLE setup".into()));
                    match r {
                        Ok((server, st)) => {
                            if first {
                                let _ = tx.send(Ok(st));
                            } else {
                                crate::log(&format!("ble: advertising restarted ({st})"));
                            }
                            let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                run(&server, hub.clone(), resend.clone(), window)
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
        let s = Snapshot { seq: 3, meta: Meta { title: "x".into(), ..Default::default() }, art: None, version: 1, ..Default::default() };
        let f = frames_for(&s, 500);
        assert_eq!(f.len(), 2);
        assert_eq!(f[0][0], TYPE_META);
        let json: serde_json::Value = serde_json::from_slice(&f[0][7..]).unwrap();
        assert_eq!(json["seq"], 3);
        assert_eq!(f[1], vec![2, 3, 0, 0, 0, 0, 0]);
    }
}
