use crate::model::DeviceView;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::core::HSTRING;
use windows::Devices::Bluetooth::Advertisement::{
    BluetoothLEAdvertisementReceivedEventArgs, BluetoothLEAdvertisementWatcher, BluetoothLEScanningMode,
};
use windows::Devices::Bluetooth::GenericAttributeProfile::{
    GattCharacteristicProperties, GattCharacteristicUuids, GattCommunicationStatus, GattServiceUuids,
};
use windows::Devices::Bluetooth::{
    BluetoothCacheMode, BluetoothConnectionStatus, BluetoothDevice, BluetoothLEAppearanceCategories,
    BluetoothLEAppearanceSubcategories, BluetoothLEDevice,
};
use windows::Devices::Enumeration::{DeviceAccessInformation, DeviceAccessStatus, DeviceInformation};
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
        let handler =
            TypedEventHandler::<BluetoothLEAdvertisementWatcher, BluetoothLEAdvertisementReceivedEventArgs>::new(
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

// windows 0.61 ne réexporte pas IAsyncOperation ni AsyncStatus::Started (0).
macro_rules! wait_until {
    ($deadline:expr, $request:expr) => {{
        let deadline = $deadline;
        if Instant::now() >= deadline {
            return None;
        }
        let op = $request.ok()?;
        while op.Status().ok()?.0 == 0 {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                let _ = op.Cancel();
                return None;
            }
            std::thread::sleep(remaining.min(Duration::from_millis(10)));
        }
        op.GetResults().ok()?
    }};
}

pub fn paired_with_battery(live_names: &HashMap<String, &'static str>, known: &[DeviceView]) -> Vec<DeviceView> {
    let mut out = Vec::<DeviceView>::new();
    let selectors = [
        (true, BluetoothLEDevice::GetDeviceSelectorFromConnectionStatus(BluetoothConnectionStatus::Connected)),
        (false, BluetoothDevice::GetDeviceSelectorFromPairingState(true)),
    ];
    for (ble, selector) in selectors {
        if !ble && live_names.is_empty() {
            continue;
        }
        let Ok(selector) = selector else { continue };
        let Some(list) = enumerate(&selector) else { continue };
        for info in list {
            let Ok(name) = info.Name() else { continue };
            let name = name.to_string();
            let function = live_names.get(&name.to_lowercase()).copied();
            if name.trim().is_empty()
                || (!ble && function.is_none())
                || known.iter().any(|item| item.percent.is_some() && crate::similar(&item.name, &name))
                || out.iter().any(|item| crate::similar(&item.name, &name) && (!ble || item.percent.is_some()))
            {
                continue;
            }
            let Ok(id) = info.Id() else { continue };
            let mut kind = input_kind(&name, function);
            let mut percent = None;
            if ble {
                if info.Pairing().and_then(|pair| pair.IsPaired()).ok() != Some(true) {
                    continue;
                }
                if matches!(kind, "keyboard" | "mouse" | "other") {
                    let until = Instant::now() + Duration::from_millis(450);
                    percent = ble_battery(&id, until, &mut kind);
                }
            }
            if (function.is_none() || kind == "other") && percent.is_none() {
                continue;
            }
            insert_preferred(
                &mut out,
                DeviceView {
                    id: format!("bt-{id}"),
                    name,
                    kind: kind.into(),
                    percent,
                    charging: false,
                    full: false,
                    detail: percent.is_none().then(|| "Batterie non communiquée".into()),
                    stale: false,
                },
            );
        }
    }
    out
}

fn enumerate(selector: &HSTRING) -> Option<Vec<DeviceInformation>> {
    let deadline = Instant::now() + Duration::from_millis(500);
    let list = wait_until!(deadline, DeviceInformation::FindAllAsyncAqsFilter(selector));
    Some(list.into_iter().collect())
}

fn insert_preferred(out: &mut Vec<DeviceView>, candidate: DeviceView) {
    if let Some(current) = out.iter_mut().find(|item| crate::similar(&item.name, &candidate.name)) {
        if current.percent.is_none() && candidate.percent.is_some() {
            *current = candidate;
        }
    } else {
        out.push(candidate);
    }
}

fn ble_battery(id: &HSTRING, deadline: Instant, kind: &mut &'static str) -> Option<u8> {
    if DeviceAccessInformation::CreateFromId(id).ok()?.CurrentStatus().ok()? != DeviceAccessStatus::Allowed {
        return None;
    }
    let device = wait_until!(deadline, BluetoothLEDevice::FromIdAsync(id));
    if device.ConnectionStatus().ok()? != BluetoothConnectionStatus::Connected {
        return None;
    }
    if *kind == "other" {
        *kind = appearance_kind(&device)?;
    }
    let cached = BluetoothCacheMode::Cached;
    let services = wait_until!(
        deadline,
        device.GetGattServicesForUuidWithCacheModeAsync(GattServiceUuids::Battery().ok()?, cached)
    );
    if services.Status().ok()? != GattCommunicationStatus::Success {
        return None;
    }
    let service = services.Services().ok()?.GetAt(0).ok()?;
    if service.DeviceAccessInformation().ok()?.CurrentStatus().ok()? != DeviceAccessStatus::Allowed
        || device.ConnectionStatus().ok()? != BluetoothConnectionStatus::Connected
    {
        return None;
    }
    let levels = wait_until!(
        deadline,
        service.GetCharacteristicsForUuidWithCacheModeAsync(GattCharacteristicUuids::BatteryLevel().ok()?, cached)
    );
    if levels.Status().ok()? != GattCommunicationStatus::Success {
        return None;
    }
    let level = levels.Characteristics().ok()?.GetAt(0).ok()?;
    if !level.CharacteristicProperties().ok()?.contains(GattCharacteristicProperties::Read)
        || device.ConnectionStatus().ok()? != BluetoothConnectionStatus::Connected
    {
        return None;
    }
    let result = wait_until!(deadline, level.ReadValueWithCacheModeAsync(BluetoothCacheMode::Uncached));
    if result.Status().ok()? != GattCommunicationStatus::Success
        || device.ConnectionStatus().ok()? != BluetoothConnectionStatus::Connected
    {
        return None;
    }
    let buffer = result.Value().ok()?;
    if buffer.Length().ok()? != 1 {
        return None;
    }
    DataReader::FromBuffer(&buffer).ok()?.ReadByte().ok().filter(|value| *value <= 100)
}

fn appearance_kind(device: &BluetoothLEDevice) -> Option<&'static str> {
    let appearance = device.Appearance().ok()?;
    if appearance.Category().ok()? != BluetoothLEAppearanceCategories::HumanInterfaceDevice().ok()? {
        return None;
    }
    let subcategory = appearance.SubCategory().ok()?;
    if subcategory == BluetoothLEAppearanceSubcategories::Keyboard().ok()? {
        Some("keyboard")
    } else if subcategory == BluetoothLEAppearanceSubcategories::Mouse().ok()? {
        Some("mouse")
    } else {
        None
    }
}

pub(crate) fn input_kind(name: &str, function: Option<&'static str>) -> &'static str {
    match (classify(name), function) {
        ("other", Some(kind @ ("keyboard" | "mouse"))) => kind,
        (kind, _) => kind,
    }
}

pub(crate) fn classify(name: &str) -> &'static str {
    let n = name.to_lowercase();
    let compact: String = n.chars().filter(char::is_ascii_alphanumeric).collect();
    let family = |names: &[&str]| names.iter().any(|part| compact.contains(part));
    let model = |prefix: char| {
        n.split(|c: char| !c.is_ascii_alphanumeric()).any(|word| {
            let digits = word.trim_end_matches('s').strip_prefix(prefix);
            digits.is_some_and(|code| code.len() == 3 && code.bytes().all(|b| b.is_ascii_digit()))
        })
    };
    if n.contains("airpods") || n.contains("buds") {
        "earbuds"
    } else if n.contains("xbox") || n.contains("controller") || n.contains("manette") {
        "gamepad"
    } else if n.contains("headset") || n.contains("casque") || n.contains("headphone") {
        "headset"
    } else if n.contains("keyboard") || n.contains("clavier") {
        "keyboard"
    } else if n.contains("mouse") || n.contains("souris") {
        "mouse"
    } else if model('k')
        || family(&[
            "k380",
            "mxkeys",
            "mxmechanical",
            "popkeys",
            "falchion",
            "rogazoth",
            "strixscope",
            "g915",
            "g613",
            "blackwidow",
            "deathstalker",
        ])
    {
        "keyboard"
    } else if model('m')
        || family(&[
            "mxmaster",
            "mxanywhere",
            "mxvertical",
            "mxergo",
            "logilift",
            "logitechlift",
            "rogkeris",
            "rogstriximpact",
            "rogharpe",
            "roggladius",
            "deathadder",
            "basilisk",
            "orochi",
        ])
        || compact == "lift"
    {
        "mouse"
    } else {
        "other"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_input_devices_without_generic_labels() {
        assert_eq!(input_kind("Q1 Max", Some("keyboard")), "keyboard");
        assert_eq!(input_kind("Q1 Max", None), "other");
        assert_eq!(input_kind("MX Master 3S", Some("keyboard")), "mouse");
        for name in ["ROG Falchion RX Low Profile", "MX Keys S", "MX Mechanical Mini", "K380", "Pebble Keys 2 K380s"] {
            assert_eq!(classify(name), "keyboard", "{name}");
        }
        for name in ["MX Master 3S", "MX Anywhere 3", "MX Vertical", "M720 Triathlon", "Lift"] {
            assert_eq!(classify(name), "mouse", "{name}");
        }
        assert_eq!(classify("AirPods Pro 2"), "earbuds");
        assert_eq!(classify("Xbox Wireless Controller"), "gamepad");
        assert_eq!(classify("MX Creative Console"), "other");
    }

    #[test]
    fn battery_wins_in_either_enumeration_order() {
        let classic = DeviceView {
            id: "classic".into(),
            name: "MX Keys".into(),
            kind: "keyboard".into(),
            percent: None,
            charging: false,
            full: false,
            detail: Some("Batterie non communiquée".into()),
            stale: false,
        };
        let ble =
            DeviceView { id: "ble".into(), name: "MX KEYS".into(), percent: Some(0), detail: None, ..classic.clone() };
        let mut out = Vec::new();
        insert_preferred(&mut out, classic.clone());
        insert_preferred(&mut out, ble.clone());
        insert_preferred(&mut out, classic);
        assert_eq!(out, [ble]);
    }
}
