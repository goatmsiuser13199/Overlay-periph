use crate::curve::voltage_percent;
use crate::model::DeviceView;
use hidapi::{HidApi, HidDevice};
use std::collections::HashMap;
use std::sync::{Mutex, OnceLock};
use std::thread;
use std::time::Duration;

fn names() -> &'static Mutex<HashMap<String, String>> {
    static NAMES: OnceLock<Mutex<HashMap<String, String>>> = OnceLock::new();
    NAMES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn features() -> &'static Mutex<HashMap<(String, u8, u16), u8>> {
    static FEATURES: OnceLock<Mutex<HashMap<(String, u8, u16), u8>>> = OnceLock::new();
    FEATURES.get_or_init(|| Mutex::new(HashMap::new()))
}

const LOGITECH: u16 = 0x046D;
const SW: u8 = 0x0A;

pub fn scan(api: &HidApi) -> Vec<DeviceView> {
    let mut out = Vec::new();
    let mut seen = Vec::new();
    for info in api.device_list() {
        if info.vendor_id() != LOGITECH {
            continue;
        }
        let page = info.usage_page();
        if page != 0xFF43 && page != 0xFF00 && page != 0xFF01 && page != 0xFF02 {
            continue;
        }
        let path = info.path().to_string_lossy().into_owned();
        let key = format!("{:04x}:{:04x}:{path}", info.vendor_id(), info.product_id());
        if seen.iter().any(|s| s == &key) {
            continue;
        }
        let Ok(dev) = api.open_path(info.path()) else {
            continue;
        };
        let _ = dev.set_blocking_mode(false);
        if let Some(view) = read_logitech(&dev, &path, info.product_id(), info.product_string()) {
            seen.push(key);
            out.push(view);
        }
    }
    out
}

fn read_logitech(dev: &HidDevice, path: &str, pid: u16, product: Option<&str>) -> Option<DeviceView> {
    for index in [0xFFu8, 0x01, 0x00] {
        if let Some(view) = read_index(dev, path, index, pid, product) {
            return Some(view);
        }
    }
    if let Ok(mut cache) = features().lock() {
        cache.retain(|(cached, _, _), _| cached != path);
    }
    for index in [0xFFu8, 0x01, 0x00] {
        if let Some(view) = read_index(dev, path, index, pid, product) {
            return Some(view);
        }
    }
    None
}

fn read_index(dev: &HidDevice, path: &str, index: u8, pid: u16, product: Option<&str>) -> Option<DeviceView> {
    let name = cached_name(path)
        .or_else(|| device_name(dev, path, index))
        .or_else(|| product.map(|s| s.to_string()))
        .unwrap_or_else(|| "Logitech".into());

    if let Some((percent, charging)) = battery_status(dev, path, index) {
        return Some(view(pid, index, name, Some(percent), charging, false, false, None));
    }
    if let Some((percent, charging)) = battery_voltage(dev, path, index) {
        return Some(view(pid, index, name, Some(percent), charging, false, false, None));
    }
    if let Some((percent, charging, linked, full)) = adc_battery(dev, path, index) {
        if !linked {
            return None;
        }
        let shown = if charging && !full {
            percent.min(99)
        } else if full {
            100
        } else {
            percent
        };
        return Some(view(
            pid,
            index,
            name,
            Some(shown),
            charging && !full,
            full,
            false,
            None,
        ));
    }
    None
}

fn view(
    pid: u16,
    index: u8,
    name: String,
    percent: Option<u8>,
    charging: bool,
    full: bool,
    stale: bool,
    detail: Option<String>,
) -> DeviceView {
    let kind = if name.to_lowercase().contains("headset")
        || name.to_lowercase().contains("g733")
        || name.to_lowercase().contains("casque")
    {
        "headset"
    } else if name.to_lowercase().contains("keyboard") || name.to_lowercase().contains("clavier") {
        "keyboard"
    } else if name.to_lowercase().contains("mouse") || name.to_lowercase().contains("souris") {
        "mouse"
    } else {
        "other"
    };
    DeviceView {
        id: format!("logi-{pid:04x}-{index:02x}"),
        name,
        kind: kind.into(),
        percent,
        charging,
        full,
        detail,
        stale,
    }
}

fn cached_name(path: &str) -> Option<String> {
    names().lock().ok()?.get(path).cloned()
}

fn battery_status(dev: &HidDevice, path: &str, index: u8) -> Option<(u8, bool)> {
    let feat = feature_index(dev, path, index, 0x1000)?;
    let reply = request(dev, index, feat, 0x00, &[])?;
    let percent = reply[4];
    if percent > 100 {
        return None;
    }
    let status = reply[6];
    let charging = status == 1 || status == 2 || status == 4;
    Some((percent, charging))
}

fn battery_voltage(dev: &HidDevice, path: &str, index: u8) -> Option<(u8, bool)> {
    let feat = feature_index(dev, path, index, 0x1001)?;
    let reply = request(dev, index, feat, 0x00, &[])?;
    let mv = u16::from_be_bytes([reply[4], reply[5]]) as i32;
    if mv < 3000 || mv > 4500 {
        return None;
    }
    let flags = reply[6];
    let charging = flags & 0x80 != 0;
    Some((voltage_percent(mv), charging))
}

fn adc_battery(dev: &HidDevice, path: &str, index: u8) -> Option<(u8, bool, bool, bool)> {
    let feat = feature_index(dev, path, index, 0x1F20)?;
    let reply = request(dev, index, feat, 0x00, &[])?;
    let mv = u16::from_be_bytes([reply[4], reply[5]]) as i32;
    let flags = reply[6];
    let linked = flags & 0x01 != 0;
    if !linked {
        return Some((0, false, false, false));
    }
    if mv < 3000 || mv > 4500 {
        return None;
    }
    let full = flags & 0x04 != 0;
    let charging = flags & 0x02 != 0;
    Some((voltage_percent(mv), charging, true, full))
}

fn device_name(dev: &HidDevice, path: &str, index: u8) -> Option<String> {
    let feat = feature_index(dev, path, index, 0x0005)?;
    let len_reply = request(dev, index, feat, 0x00, &[])?;
    let len = len_reply[4] as usize;
    if len == 0 || len > 40 {
        return None;
    }
    let mut bytes = Vec::new();
    let mut offset = 0u8;
    while bytes.len() < len && offset < 40 {
        let reply = request(dev, index, feat, 0x01, &[offset])?;
        bytes.extend_from_slice(&reply[4..20]);
        offset = offset.saturating_add(16);
    }
    let name = String::from_utf8_lossy(&bytes[..len.min(bytes.len())])
        .trim_matches(char::from(0))
        .trim()
        .to_string();
    if name.is_empty() {
        None
    } else {
        if let Ok(mut cache) = names().lock() {
            cache.insert(path.to_string(), name.clone());
        }
        Some(name)
    }
}

fn feature_index(dev: &HidDevice, path: &str, index: u8, feature: u16) -> Option<u8> {
    let key = (path.to_string(), index, feature);
    if let Ok(cache) = features().lock() {
        if let Some(found) = cache.get(&key).copied() {
            return Some(found);
        }
    }
    let reply = request(dev, index, 0x00, 0x00, &[(feature >> 8) as u8, feature as u8])?;
    let found = reply[4];
    if found == 0 {
        None
    } else {
        if let Ok(mut cache) = features().lock() {
            cache.insert(key, found);
        }
        Some(found)
    }
}

fn request(dev: &HidDevice, index: u8, feature: u8, func: u8, params: &[u8]) -> Option<[u8; 20]> {
    drain(dev);
    let mut pkt = [0u8; 20];
    pkt[0] = 0x11;
    pkt[1] = index;
    pkt[2] = feature;
    pkt[3] = (func << 4) | SW;
    for (i, b) in params.iter().take(16).enumerate() {
        pkt[4 + i] = *b;
    }
    dev.write(&pkt).ok()?;
    for _ in 0..8 {
        thread::sleep(Duration::from_millis(20));
        let mut buf = [0u8; 64];
        let n = dev.read_timeout(&mut buf, 40).ok()?;
        if n >= 7 && buf[0] == 0x11 && buf[1] == index && buf[2] == feature && buf[3] == pkt[3] {
            let mut out = [0u8; 20];
            out.copy_from_slice(&buf[..20]);
            return Some(out);
        }
        if n >= 6 && buf[0] == 0x11 && buf[2] == 0x8F {
            return None;
        }
    }
    None
}

fn drain(dev: &HidDevice) {
    let mut buf = [0u8; 64];
    for _ in 0..8 {
        match dev.read_timeout(&mut buf, 0) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
    }
}
