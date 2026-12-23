use crate::model::DeviceView;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Devices::Bluetooth::Advertisement::{
    BluetoothLEAdvertisementReceivedEventArgs, BluetoothLEAdvertisementWatcher, BluetoothLEScanningMode,
};
use windows::Devices::Bluetooth::{BluetoothDevice, BluetoothLEDevice};
use windows::Devices::Enumeration::DeviceInformation;
use windows::Foundation::TypedEventHandler;
use windows::Storage::Streams::DataReader;

#[derive(Clone, Default)]
pub struct AirpodsCache {
    inner: Arc<Mutex<Option<(DeviceView, Instant)>>>,
}

impl AirpodsCache {
    pub fn snapshot(&self) -> Option<DeviceView> {
        let guard = self.inner.lock().ok()?;
        let (view, seen) = guard.as_ref()?;
        if seen.elapsed() > Duration::from_secs(45) {
            return None;
        }
        Some(view.clone())
    }

    fn store(&self, view: DeviceView) {
        if let Ok(mut guard) = self.inner.lock() {
            *guard = Some((view, Instant::now()));
        }
    }
}

pub fn start_airpods_watcher(cache: AirpodsCache) {
    std::thread::spawn(move || {
        let Ok(watcher) = BluetoothLEAdvertisementWatcher::new() else {
            return;
        };
        let _ = watcher.SetScanningMode(BluetoothLEScanningMode::Passive);
        let cache_cb = cache.clone();
        let handler = TypedEventHandler::<BluetoothLEAdvertisementWatcher, BluetoothLEAdvertisementReceivedEventArgs>::new(
            move |_, args| {
                if let Some(args) = args.as_ref() {
                    if let Some(view) = parse_airpods(args) {
                        cache_cb.store(view);
                    }
                }
                Ok(())
            },
        );
        if watcher.Received(&handler).is_err() {
            return;
        }
        if watcher.Start().is_err() {
            return;
        }
        loop {
            std::thread::sleep(std::time::Duration::from_secs(60));
        }
    });
}

fn parse_airpods(args: &BluetoothLEAdvertisementReceivedEventArgs) -> Option<DeviceView> {
    let advertisement = args.Advertisement().ok()?;
    let data = advertisement.ManufacturerData().ok()?;
    for item in data {
        if item.CompanyId().ok()? != 0x004C {
            continue;
        }
        let buffer = item.Data().ok()?;
        let reader = DataReader::FromBuffer(&buffer).ok()?;
        let len = reader.UnconsumedBufferLength().ok()? as usize;
        let mut payload = vec![0u8; len];
        reader.ReadBytes(&mut payload).ok()?;
        if let Some(view) = decode_proximity(&payload) {
            return Some(view);
        }
    }
    None
}

fn decode_proximity(payload: &[u8]) -> Option<DeviceView> {
    if payload.len() < 8 || payload[0] != 0x07 {
        return None;
    }
    let left_primary = payload[5] & 0x20 != 0;
    let first = nibble_percent((payload[6] >> 4) & 0x0F);
    let second = nibble_percent(payload[6] & 0x0F);
    let (left, right) = if left_primary { (first, second) } else { (second, first) };
    let case = nibble_percent(payload[7] & 0x0F);
    let percent = [left, right, case].into_iter().flatten().min();
    let model = match u16::from_be_bytes([payload[3], payload[4]]) {
        0x0220 | 0x0E20 => "AirPods Pro",
        0x0F20 => "AirPods Pro 2",
        0x1420 => "AirPods Pro 2 USB-C",
        0x2420 => "AirPods Pro 3",
        0x0320 => "AirPods 3",
        0x1320 => "AirPods 4",
        0x0A20 => "AirPods Max",
        0x0221 | 0x1220 => "AirPods",
        _ => "AirPods",
    };
    let mut parts = Vec::new();
    if let Some(v) = left {
        parts.push(format!("G {v}%"));
    }
    if let Some(v) = right {
        parts.push(format!("D {v}%"));
    }
    if let Some(v) = case {
        parts.push(format!("Boîtier {v}%"));
    }
    Some(DeviceView {
        id: "airpods".into(),
        name: model.into(),
        kind: "earbuds".into(),
        percent,
        charging: payload[7] & 0x40 != 0,
        full: false,
        detail: if parts.is_empty() { None } else { Some(parts.join(", ")) },
        stale: false,
    })
}

fn nibble_percent(n: u8) -> Option<u8> {
    match n {
        0x0..=0x9 => Some(n * 10),
        0xA => Some(100),
        _ => None,
    }
}

pub fn paired_with_battery(live_names: &[String]) -> Vec<DeviceView> {
    let mut out = Vec::new();
    if let Ok(selector) = BluetoothDevice::GetDeviceSelectorFromPairingState(true) {
        push_connected(&mut out, &selector, live_names);
    }
    if let Ok(selector) = BluetoothLEDevice::GetDeviceSelectorFromPairingState(true) {
        push_connected(&mut out, &selector, live_names);
    }
    out
}

fn push_connected(out: &mut Vec<DeviceView>, selector: &windows::core::HSTRING, live_names: &[String]) {
    let Ok(op) = DeviceInformation::FindAllAsyncAqsFilter(selector) else {
        return;
    };
    let Ok(list) = op.get() else {
        return;
    };
    for info in list {
        let Ok(name) = info.Name() else { continue };
        let name = name.to_string();
        if name.is_empty() || out.iter().any(|item| item.name.eq_ignore_ascii_case(&name)) {
            continue;
        }
        let id = info.Id().map(|s| s.to_string()).unwrap_or_else(|_| name.clone());
        if !crate::pnp_battery::name_live(live_names, &name) {
            continue;
        }
        let kind = classify(&name);
        if kind == "other" {
            continue;
        }
        out.push(DeviceView {
            id: format!("bt-{id}"),
            name,
            kind: kind.into(),
            percent: None,
            charging: false,
            full: false,
            detail: Some("Batterie non communiquée".into()),
            stale: false,
        });
    }
}

fn classify(name: &str) -> &'static str {
    let n = name.to_lowercase();
    if n.contains("airpods") || n.contains("buds") {
        "earbuds"
    } else if n.contains("xbox") || n.contains("controller") || n.contains("manette") {
        "gamepad"
    } else if n.contains("keyboard") || n.contains("clavier") || n.contains("k380") {
        "keyboard"
    } else if n.contains("mouse") || n.contains("souris") {
        "mouse"
    } else if n.contains("headset") || n.contains("casque") || n.contains("headphone") {
        "headset"
    } else {
        "other"
    }
}
